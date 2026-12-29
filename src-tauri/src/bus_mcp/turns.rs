//! #459 (`docs/design-agent-view.md`, section 5): the moderator tool
//! `read_turns`. It reads the turns of an agent from the store
//! (`Store::turns_from`), never from the hub, and writes nothing.
//!
//! `tools::call` checks the session and the moderator before it calls this
//! file. This file reads the arguments (section 5.1), finds the target with
//! the rule of `compact_target` (section 5.4), and builds the answer of
//! section 5.2 within the budget of section 5.3.
//!
//! **Redaction, then the cut.** Each text that the answer gives (the turn
//! input, each row text, each tool input, tool result, error text, tool ID
//! and tool name) goes through `TokenTable::redact` first, and the cut of
//! its field comes after it. A live token is thus replaced as a whole before
//! a cut can split it: no part of a live token stays in a cut text. In the
//! other order, a cut through a token leaves a part that no longer matches
//! the token, and the redaction cannot find it. For this reason each count
//! of bytes in the answer (`cut`, `input_bytes`) is a count of the text after
//! the redaction.
//!
//! Provider names stay out of this module: a tool name of an agent is data.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{Value, json};

use super::tokens::{TokenTable, redact_json_texts};
use super::tools::{
    TURN_BUDGET_BYTES, echo, hub_error, invalid, optional_integer, optional_string, parse_args,
    present, read,
};
use super::{MemberRef, ToolOutcome};
use crate::hub::validate::compact_target;
use crate::model::{Member, TurnEventKind, UnixMillis};
use crate::store::{Store, StoreError, TurnCursor, TurnEventRow, TurnPage};

/// The default count of turns (section 5.1).
const DEFAULT_TURNS: u32 = 3;
/// The largest count of turns (section 5.1).
const MAX_TURNS: u32 = 20;

/// The JSON size of a field with `detail: "brief"` (section 5.2).
const BRIEF_FIELD_BYTES: usize = 1024;
/// The JSON size of the text of a `text` row with `detail: "brief"`.
const BRIEF_TEXT_BYTES: usize = 4096;
/// The JSON size of each field with `detail: "full"`, also of the turn
/// input.
const FULL_FIELD_BYTES: usize = 16 * 1024;
/// The JSON size of a short field: a tool ID, a tool name, and the `tool`,
/// `decision` and `by` of a permission row. These texts are short; the cut
/// only keeps a stored text of an unusual size out of the budget. Their cut
/// is not counted.
const SHORT_FIELD_BYTES: usize = 256;

/// The largest JSON text of a turn head: the input field and the other
/// fields (an ID, two short texts, three numbers and a boolean).
const MAX_HEAD_BYTES: usize = FULL_FIELD_BYTES + 512;
/// The largest JSON text of a row: one long field, two short fields and the
/// other fields.
const MAX_ROW_BYTES: usize = FULL_FIELD_BYTES + 2 * SHORT_FIELD_BYTES + 256;

// One head and one row always fit in the budget, so the answer that holds
// the minimum (one head and one row) is in the budget too.
const _: () = assert!(MAX_HEAD_BYTES + MAX_ROW_BYTES <= TURN_BUDGET_BYTES);

/// The arguments of `read_turns`, as the schema of section 5.1 gives them.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawArgs {
    member: Value,
    #[serde(default, deserialize_with = "present")]
    turns: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    before_turn: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    after_turn: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    turn: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    from_row: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    to_row: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    detail: Option<Value>,
}

/// The checked arguments.
struct Args {
    member: String,
    turns: u32,
    cursor: TurnCursor,
    from_row: u32,
    to_row: Option<u32>,
    full: bool,
}

impl Args {
    /// Checks the arguments (section 5.1). Each error is
    /// `invalid arguments: <reason>`.
    fn parse(args: Value) -> Result<Self, super::ToolError> {
        let raw: RawArgs = parse_args(args)?;
        let member = optional_string("member", Some(raw.member))?.unwrap_or_default();
        let turns = match optional_integer("turns", raw.turns)? {
            None => DEFAULT_TURNS,
            Some(turns) => u32::try_from(turns)
                .ok()
                .filter(|turns| (1..=MAX_TURNS).contains(turns))
                .ok_or_else(|| invalid(&format!("turns must be from 1 to {MAX_TURNS}")))?,
        };
        let before = optional_string("before_turn", raw.before_turn)?;
        let after = optional_string("after_turn", raw.after_turn)?;
        let turn = optional_string("turn", raw.turn)?;
        let cursor = match (before, after, turn.clone()) {
            (None, None, None) => TurnCursor::Newest,
            (Some(id), None, None) => TurnCursor::Before(id.into()),
            (None, Some(id), None) => TurnCursor::After(id.into()),
            (None, None, Some(id)) => TurnCursor::At(id.into()),
            _ => {
                return Err(invalid(
                    "give at most one of before_turn, after_turn and turn",
                ));
            }
        };
        let from_row = row_number("from_row", raw.from_row, 0)?;
        let to_row = row_number("to_row", raw.to_row, 1)?;
        if turn.is_none() && (from_row.is_some() || to_row.is_some()) {
            return Err(invalid("from_row and to_row need turn"));
        }
        let from_row = from_row.unwrap_or(0);
        if let Some(to_row) = to_row
            && from_row >= to_row
        {
            return Err(invalid("from_row must be less than to_row"));
        }
        let full = match optional_string("detail", raw.detail)?.as_deref() {
            None | Some("brief") => false,
            Some("full") => true,
            Some(_) => return Err(invalid("detail must be brief or full")),
        };
        Ok(Self {
            member,
            turns,
            cursor,
            from_row,
            to_row,
            full,
        })
    }

    /// `true` for the cursors that read forward in time (section 5.3).
    fn forward(&self) -> bool {
        matches!(self.cursor, TurnCursor::After(_) | TurnCursor::At(_))
    }

    /// The text that the calls of a note add after their own fields.
    fn detail_text(&self) -> &'static str {
        if self.full { ", detail: \"full\"" } else { "" }
    }
}

/// A row number of the schema: an integer of `min` or more that fits in the
/// `idx` of a row.
fn row_number(name: &str, value: Option<Value>, min: u32) -> Result<Option<u32>, super::ToolError> {
    match optional_integer(name, value)? {
        None => Ok(None),
        Some(number) => u32::try_from(number)
            .ok()
            .filter(|number| *number >= min)
            .map(Some)
            .ok_or_else(|| {
                invalid(&format!(
                    "{name} must be from {min} to {max}",
                    max = u32::MAX
                ))
            }),
    }
}

/// `read_turns` for the member of a token. The caller is the active
/// moderator (`tools::call`).
pub(super) async fn read_turns(
    store: &Store,
    tokens: &TokenTable,
    member: &MemberRef,
    args: Value,
) -> ToolOutcome {
    let args = Args::parse(args)?;
    let roster = read(store.members(&member.room)).await?;
    let target = compact_target(&args.member, &roster).map_err(|error| hub_error(&error))?;
    // `At` reads one turn: `turns` is at least 1, so the limit gives it.
    let pages = read(async {
        match store
            .turns_map(
                &target.id,
                &args.cursor,
                args.turns,
                args.from_row,
                args.to_row,
                |row| bound_row(row, tokens),
            )
            .await
        {
            Err(StoreError::NotFound(_)) => Ok(None),
            other => other.map(Some),
        }
    })
    .await?;
    let Some(mut pages) = pages else {
        let id = match &args.cursor {
            TurnCursor::Before(id) | TurnCursor::After(id) | TurnCursor::At(id) => id.as_str(),
            TurnCursor::Newest => "",
        };
        return Err(invalid(&format!(
            "\"{}\" is not a turn of \"{}\"",
            echo(id),
            target.name
        )));
    };
    // #490: the thinking summary is for the user only. The numbers of the
    // other rows do not change, so the answer can have a gap in `row`.
    for page in &mut pages {
        page.events
            .retain(|row| row.kind != TurnEventKind::Thinking);
    }
    tracing::debug!(
        member = %member.member,
        target = %target.id,
        turns = pages.len(),
        "read_turns read the store"
    );
    let maker = Maker {
        limits: Limits::of(args.full),
        tokens,
        now: now_millis(),
        made: std::cell::Cell::new(0),
    };
    let answer = answer(target, &args, &pages, &maker);
    tracing::debug!(
        member = %member.member,
        rows = pages.iter().map(|page| page.events.len()).sum::<usize>(),
        made_bytes = maker.made.get(),
        "read_turns made the answer"
    );
    Ok(answer)
}

/// #490: the payload key with the bytes that [`bound_row`] left out.
const LEFT_OUT: &str = "leftOut";

/// #490: one stored row for the answer. A stored tool result can have 256 KiB
/// and an answer gives at most [`FULL_FIELD_BYTES`] of it: the pages keep only
/// that part of a long one, and the count of the other bytes. The text of the
/// thinking summary does not stay either.
fn bound_row(mut row: TurnEventRow, tokens: &TokenTable) -> TurnEventRow {
    if row.kind == TurnEventKind::Thinking {
        row.payload = Value::Null;
    } else if row.kind == TurnEventKind::ToolResult
        && text_field(&row.payload, "summary").len() > 2 * FULL_FIELD_BYTES
    {
        let (kept, left) = redact_and_cut(
            tokens,
            text_field(&row.payload, "summary"),
            FULL_FIELD_BYTES,
        );
        row.payload["summary"] = Value::String(kept);
        row.payload[LEFT_OUT] = json!(left);
    }
    row
}

/// The time now, in milliseconds since the Unix epoch. A clock before the
/// epoch gives 0.
fn now_millis() -> UnixMillis {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// The JSON sizes of the fields for one `detail`.
struct Limits {
    /// Each field but the text of a `text` row and the turn input.
    field: usize,
    /// The text of a `text` row.
    text: usize,
    /// The turn input. `None`: the head has no input (`brief`).
    input: Option<usize>,
}

impl Limits {
    fn of(full: bool) -> Self {
        if full {
            Self {
                field: FULL_FIELD_BYTES,
                text: FULL_FIELD_BYTES,
                input: Some(FULL_FIELD_BYTES),
            }
        } else {
            Self {
                field: BRIEF_FIELD_BYTES,
                text: BRIEF_TEXT_BYTES,
                input: None,
            }
        }
    }
}

/// The bytes that `c` takes in a JSON string, as `serde_json` writes it:
/// two for a quote, a backslash and the five control characters with a
/// short escape, six for each other control character below U+0020, else
/// the UTF-8 bytes of the character.
fn json_char_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\u{8}' | '\u{c}' | '\n' | '\r' | '\t' => 2,
        '\u{0}'..='\u{1f}' => 6,
        _ => c.len_utf8(),
    }
}

/// The bytes of the JSON string of `text`, with its two quotes.
#[cfg(test)]
fn json_len(text: &str) -> usize {
    2 + text.chars().map(json_char_len).sum::<usize>()
}

/// The longest start of `text` that ends at a character boundary and whose
/// JSON string has at most `limit` bytes, and the count of bytes of `text`
/// after it.
fn cut(text: &str, limit: usize) -> (&str, usize) {
    let mut size = 2;
    for (index, c) in text.char_indices() {
        size += json_char_len(c);
        if size > limit {
            return (&text[..index], text.len() - index);
        }
    }
    (text, 0)
}

/// `text` after the redaction, cut to `limit` (the module documentation
/// gives the order). The given text and the count of bytes that it leaves
/// out.
fn redact_and_cut(tokens: &TokenTable, text: &str, limit: usize) -> (String, usize) {
    let redacted = tokens.redact(text);
    let (given, left) = cut(&redacted, limit);
    (given.to_owned(), left)
}

/// A short field: redacted and cut, with no count.
fn short(tokens: &TokenTable, text: &str) -> String {
    redact_and_cut(tokens, text, SHORT_FIELD_BYTES).0
}

/// The text of a payload field. A field that is not a string is empty.
fn text_field<'a>(payload: &'a Value, name: &str) -> &'a str {
    payload.get(name).and_then(Value::as_str).unwrap_or("")
}

/// The JSON size of `value` in a list: its text and one comma.
fn size_of(value: &Value) -> usize {
    value.to_string().len() + 1
}

/// The row of section 5.2 for one stored row.
fn row_value(row: &TurnEventRow, limits: &Limits, tokens: &TokenTable) -> Value {
    let payload = &row.payload;
    let kind = row.kind.as_str();
    match row.kind {
        TurnEventKind::Text => {
            let (text, cut) = redact_and_cut(tokens, text_field(payload, "text"), limits.text);
            let mut value = json!({ "row": row.idx, "kind": kind, "text": text, "cut": cut });
            // #459, issue 5 (c): the text of a subagent names the tool call
            // that started the subagent.
            if let Some(parent) = payload.get("parent").and_then(Value::as_str) {
                value["parent"] = json!(short(tokens, parent));
            }
            value
        }
        // #490: `read_turns` drops these rows before the answer. No text goes
        // out here either.
        TurnEventKind::Thinking => json!({ "row": row.idx, "kind": kind }),
        // #459, issue 5 (b): the plan of the agent.
        TurnEventKind::Plan => plan_value(row.idx, payload, limits.field, tokens),
        TurnEventKind::ToolCall => {
            // A tool input is its JSON text (section 5.2). Each string of
            // the value is redacted first, on a copy: in the JSON text an
            // escape (`\u0001`) can join a token to a hex run that is too
            // long for the check of `TokenTable::redact` (P3-1 of the review
            // of PR #468). The text is redacted again before the cut.
            let mut input = payload.get("input").cloned().unwrap_or(Value::Null);
            redact_json_texts(&mut input, &|text| tokens.redact(text));
            let (input, cut) = redact_and_cut(tokens, &input.to_string(), limits.field);
            json!({
                "row": row.idx,
                "kind": kind,
                "id": short(tokens, text_field(payload, "id")),
                "name": short(tokens, text_field(payload, "name")),
                "input": input,
                "cut": cut,
            })
        }
        TurnEventKind::ToolResult => {
            let (result, cut) =
                redact_and_cut(tokens, text_field(payload, "summary"), limits.field);
            let left_out = payload.get(LEFT_OUT).and_then(Value::as_u64).unwrap_or(0);
            let cut = cut as u64 + left_out;
            json!({
                "row": row.idx,
                "kind": kind,
                "id": short(tokens, text_field(payload, "id")),
                "ok": payload.get("ok").and_then(Value::as_bool),
                "result": result,
                "cut": cut,
            })
        }
        // No approval ID: it means nothing to the moderator.
        TurnEventKind::Permission => json!({
            "row": row.idx,
            "kind": kind,
            "tool": short(tokens, text_field(payload, "tool")),
            "decision": short(tokens, text_field(payload, "decision")),
            "by": short(tokens, text_field(payload, "by")),
        }),
        // No input ID: it means nothing to the moderator.
        TurnEventKind::Steered => {
            let (text, cut) = redact_and_cut(tokens, text_field(payload, "text"), limits.field);
            json!({ "row": row.idx, "kind": kind, "text": text, "cut": cut })
        }
        TurnEventKind::Error => {
            let (text, cut) = redact_and_cut(tokens, text_field(payload, "message"), limits.field);
            json!({ "row": row.idx, "kind": kind, "text": text, "cut": cut })
        }
    }
}

/// The JSON size of `text` as a JSON string, with its quotes.
fn string_size(text: &str) -> usize {
    Value::from(text).to_string().len()
}

/// #459, issue 5 (b): the `plan` row. The explanation and the list of steps
/// together have at most `limit` bytes of JSON: the explanation first, then
/// each step in order while it fits, the last one cut. Each text is redacted
/// before its cut. `cut` counts the bytes of the texts that the answer
/// leaves out, and `steps_left` (present only when it is not 0) the steps
/// that it leaves out whole. The status of a step is a short field.
fn plan_value(idx: u32, payload: &Value, limit: usize, tokens: &TokenTable) -> Value {
    let mut room = limit;
    let mut left_bytes = 0;
    let explanation = match payload.get("explanation").and_then(Value::as_str) {
        Some(text) => {
            let (given, left) = redact_and_cut(tokens, text, room);
            left_bytes += left;
            room = room.saturating_sub(string_size(&given));
            json!(given)
        }
        None => Value::Null,
    };
    let stored = payload
        .get("steps")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut steps = Vec::new();
    let mut steps_left = 0;
    for item in stored {
        let text = tokens.redact(text_field(item, "step"));
        if steps_left > 0 {
            steps_left += 1;
            left_bytes += text.len();
            continue;
        }
        let status = short(tokens, text_field(item, "status"));
        // The JSON of the step with no text, and its comma. A step is given
        // only with at least one character of its text (or its empty text).
        let frame = size_of(&json!({ "step": "", "status": status })) - 2;
        let first = text.chars().next().map_or(0, json_char_len);
        let Some(text_room) = room.checked_sub(frame).filter(|room| *room >= 2 + first) else {
            steps_left += 1;
            left_bytes += text.len();
            continue;
        };
        let (given, left) = cut(&text, text_room);
        left_bytes += left;
        room = room.saturating_sub(frame + string_size(given));
        steps.push(json!({ "step": given, "status": status }));
    }
    let mut value = json!({
        "row": idx,
        "kind": TurnEventKind::Plan.as_str(),
        "explanation": explanation,
        "steps": steps,
        "cut": left_bytes,
    });
    if steps_left > 0 {
        value["steps_left"] = json!(steps_left);
    }
    value
}

/// Makes the JSON of a head or of a row only when the choice of the answer
/// needs it (P2-1 of the review of PR #468): a row that the answer does not
/// give gets no redaction, no cut and no JSON.
struct Maker<'a> {
    limits: Limits,
    tokens: &'a TokenTable,
    now: UnixMillis,
    /// The bytes of JSON of the rows that got their JSON. The rows of an
    /// older turn that does not fit whole get their JSON only up to the
    /// room that is left, so this is at most the budget and one row.
    made: std::cell::Cell<usize>,
}

impl Maker<'_> {
    /// The turn object with no `rows` (section 5.3), and its size.
    fn head(&self, page: &TurnPage) -> (Value, usize) {
        let turn = &page.turn;
        let end = turn.ended_at.unwrap_or(self.now);
        let seconds = end.saturating_sub(turn.started_at).max(0) / 1000;
        let input = self.tokens.redact(&turn.input);
        let mut head = json!({
            "turn": turn.id.as_str(),
            "trigger": turn.trigger.as_str(),
            "state": turn.state.as_str(),
            "seconds": seconds,
            "new_session": page.session_start,
            "input_bytes": input.len(),
        });
        if let Some(limit) = self.limits.input {
            let (text, left) = cut(&input, limit);
            head["input"] = json!({ "text": text, "cut": left });
        }
        let size = size_of(&head);
        (head, size)
    }

    /// The rows of `rows`, in the order of the iterator, while they fit in
    /// `room` bytes. With `force`, the first row is given also when it does
    /// not fit. The given rows (`idx` and JSON), their size, and `true` when
    /// each row of `rows` is given. The first row that does not fit is the
    /// last row that gets its JSON.
    fn fit<'r>(
        &self,
        rows: impl Iterator<Item = &'r TurnEventRow>,
        room: usize,
        force: bool,
    ) -> (Vec<(u32, Value)>, usize, bool) {
        let mut given = Vec::new();
        let mut used = 0;
        for row in rows {
            let value = row_value(row, &self.limits, self.tokens);
            let size = size_of(&value);
            self.made.set(self.made.get() + size);
            if !(force && given.is_empty()) && used + size > room {
                return (given, used, false);
            }
            used += size;
            given.push((row.idx, value));
        }
        (given, used, true)
    }
}

/// A turn of the answer.
struct Given {
    id: String,
    /// The turn has no end yet.
    running: bool,
    /// The last row that the answer gives of this turn.
    last_row: Option<u32>,
    /// The turn object of the answer, with its rows.
    value: Value,
}

impl Given {
    /// `rows` in row order.
    fn new(page: &TurnPage, mut head: Value, rows: Vec<(u32, Value)>) -> Self {
        let last_row = rows.last().map(|(idx, _)| *idx);
        head["rows"] = Value::Array(rows.into_iter().map(|(_, value)| value).collect());
        Self {
            id: page.turn.id.as_str().to_owned(),
            running: page.turn.ended_at.is_none(),
            last_row,
            value: head,
        }
    }
}

/// A turn of the answer that does not have each row of the read. By
/// construction the answer gives at least one row of it and leaves out at
/// least one (P3-3 of the review of PR #468).
struct Cut {
    turn: String,
    /// The rows of the read that the answer gives.
    given: usize,
    /// The rows of the read.
    rows: usize,
    /// Backward: the first row that the answer gives (the `to_row` of the
    /// note), so at least 1. Forward: the first row that it does not give
    /// (the `from_row` of the note), after each given row.
    edge: u32,
}

/// The choice of turns and rows within the budget (section 5.3).
struct Choice {
    /// Oldest first.
    turns: Vec<Given>,
    /// The turns of the read that the answer does not give.
    left_turns: usize,
    cut: Option<Cut>,
}

/// The newest turns: the newest turn, then each older turn while it fits
/// whole. When the newest turn alone does not fit, its head and its last
/// rows. The work stops at the first head or row that does not fit.
fn choose_back(pages: &[TurnPage], maker: &Maker<'_>) -> Choice {
    let mut kept = Vec::new();
    let mut cut_of = None;
    let mut used = 0;
    for (index, page) in pages.iter().rev().enumerate() {
        let (head, head_size) = maker.head(page);
        if index > 0 && used + head_size > TURN_BUDGET_BYTES {
            break;
        }
        let room = TURN_BUDGET_BYTES.saturating_sub(used + head_size);
        let (mut rows, size, complete) = maker.fit(page.events.iter().rev(), room, index == 0);
        rows.reverse();
        if !complete {
            // Only the newest turn is cut. A row is left out, so the first
            // given row is not the first row of the turn: its `idx` is at
            // least 1.
            if let (0, Some((edge, _))) = (index, rows.first()) {
                cut_of = Some(Cut {
                    turn: page.turn.id.as_str().to_owned(),
                    given: rows.len(),
                    rows: page.events.len(),
                    edge: *edge,
                });
                kept.push(Given::new(page, head, rows));
            }
            break;
        }
        used += head_size + size;
        kept.push(Given::new(page, head, rows));
    }
    kept.reverse();
    Choice {
        left_turns: pages.len() - kept.len(),
        turns: kept,
        cut: cut_of,
    }
}

/// The turns forward in time: each turn while it fits whole. A turn that
/// does not fit whole gives its head and its first rows when at least one
/// row fits (always for the first turn of the answer), else it is left out
/// whole. The work stops at the first head or row that does not fit.
fn choose_forward(pages: &[TurnPage], maker: &Maker<'_>) -> Choice {
    let mut kept = Vec::new();
    let mut cut_of = None;
    let mut used = 0;
    for (index, page) in pages.iter().enumerate() {
        let (head, head_size) = maker.head(page);
        if index > 0 && used + head_size > TURN_BUDGET_BYTES {
            break;
        }
        let room = TURN_BUDGET_BYTES.saturating_sub(used + head_size);
        let (rows, size, complete) = maker.fit(page.events.iter(), room, index == 0);
        if !complete {
            // The row after the given rows is the first row that does not
            // fit: the next read starts at it.
            if let (false, Some(next)) = (rows.is_empty(), page.events.get(rows.len())) {
                cut_of = Some(Cut {
                    turn: page.turn.id.as_str().to_owned(),
                    given: rows.len(),
                    rows: page.events.len(),
                    edge: next.idx,
                });
                kept.push(Given::new(page, head, rows));
            }
            break;
        }
        used += head_size + size;
        kept.push(Given::new(page, head, rows));
    }
    Choice {
        left_turns: pages.len() - kept.len(),
        turns: kept,
        cut: cut_of,
    }
}

/// The answer of section 5.2: the turns that fit, `left_out` when a part is
/// left out, and a `note` with the complete next calls when a part is left
/// out or when the newest turn of the answer still runs (P1-1 of the review
/// of PR #468).
fn answer(target: &Member, args: &Args, pages: &[TurnPage], maker: &Maker<'_>) -> Value {
    let read = pages.len();
    let forward = args.forward();
    let choice = if forward {
        choose_forward(pages, maker)
    } else {
        choose_back(pages, maker)
    };
    let call = |fields: String| {
        format!(
            "read_turns with member: \"{}\", {fields}{}",
            target.name,
            args.detail_text()
        )
    };
    let given = choice.turns.len();
    let left = choice.left_turns;
    let rows_left = choice.cut.as_ref().map_or(0, |cut| cut.rows - cut.given);
    let budget = format!("one answer holds at most about {TURN_BUDGET_BYTES} bytes of turns");
    let mut parts: Vec<String> = Vec::new();
    match (&choice.cut, forward) {
        (Some(cut), false) => {
            parts.push(format!(
                "the newest turn \"{turn}\" does not fit in one answer: the answer has its last \
                 {given_rows} of {rows} rows ({budget}). Call {call} for its earlier rows",
                turn = cut.turn,
                given_rows = cut.given,
                rows = cut.rows,
                call = call(format!(
                    "turn: \"{}\", from_row: 0, to_row: {}",
                    cut.turn, cut.edge
                )),
            ));
            if left > 0 {
                parts.push(format!(
                    "Then call {} for the earlier turns",
                    call(format!("before_turn: \"{}\", turns: {left}", cut.turn))
                ));
            }
        }
        (Some(cut), true) => {
            let to_row = args
                .to_row
                .map(|to_row| format!(", to_row: {to_row}"))
                .unwrap_or_default();
            parts.push(format!(
                "the turn \"{turn}\" does not fit in one answer: the answer has its first \
                 {given_rows} of {rows} rows ({budget}). Call {call} for its next rows",
                turn = cut.turn,
                given_rows = cut.given,
                rows = cut.rows,
                call = call(format!(
                    "turn: \"{}\", from_row: {}{to_row}",
                    cut.turn, cut.edge
                )),
            ));
            if left > 0 {
                parts.push(format!(
                    "Then call {} for the later turns",
                    call(format!("after_turn: \"{}\", turns: {left}", cut.turn))
                ));
            }
        }
        (None, false) if left > 0 => {
            let oldest = choice.turns.first().map_or("", |turn| turn.id.as_str());
            parts.push(format!(
                "the answer has the newest {given} of the {read} turns that this call read \
                 ({budget}). Call {} for the earlier turns",
                call(format!("before_turn: \"{oldest}\", turns: {left}"))
            ));
        }
        (None, true) if left > 0 => {
            let newest = choice.turns.last().map_or("", |turn| turn.id.as_str());
            parts.push(format!(
                "the answer has the first {given} of the {read} turns that this call read \
                 ({budget}). Call {} for the later turns",
                call(format!("after_turn: \"{newest}\", turns: {left}"))
            ));
        }
        (None, _) => {}
    }
    // The newest turn of the answer still runs, and the answer gives each
    // of its rows up to now (a forward cut and the later turns of a forward
    // read have their own call, and a call with `to_row` asked for a
    // closed range). The note gives the call that reads its next rows, so
    // that `after_turn` never hides them (section 5.3).
    let newest_open = !forward || (choice.cut.is_none() && left == 0);
    if let Some(newest) = choice.turns.last()
        && newest.running
        && newest_open
        && args.to_row.is_none()
    {
        let from_row = newest
            .last_row
            .map_or(if forward { args.from_row } else { 0 }, |row| {
                row.saturating_add(1)
            });
        parts.push(format!(
            "the turn \"{turn}\" still runs: its state is running. Call {next} for its next rows. \
             When an answer shows that this turn has ended, call {later} for the later turns",
            turn = newest.id,
            next = call(format!("turn: \"{}\", from_row: {from_row}", newest.id)),
            later = call(format!("after_turn: \"{}\"", newest.id)),
        ));
    }
    let mut result = json!({
        "member": target.name,
        "state": target.status.state.as_str(),
        "turns": choice.turns.into_iter().map(|turn| turn.value).collect::<Vec<_>>(),
    });
    if left > 0 || rows_left > 0 {
        result["left_out"] = json!({ "turns": left, "rows": rows_left });
    }
    if !parts.is_empty() {
        result["note"] = json!(parts.join(". "));
    }
    result
}

#[cfg(test)]
mod tests {
    //! The `read_turns` tests of `docs/design-agent-view.md`, section 11.
    //! `SessionReplaced` for `read_turns` is in `server/gate_tests.rs`, and
    //! the tool spec and `LARGE_RESULT_TOOLS` are in `tools.rs`: issue 1
    //! owns them.

    use std::collections::{HashMap, HashSet, VecDeque};

    use serde_json::json;

    use super::*;
    use crate::bus_mcp::ToolError;
    use crate::bus_mcp::tools::testing::{Fixture, hub, member};
    use crate::bus_mcp::tools::{MAX_RESULT_BYTES, READ_TURNS, call};
    use crate::hub::{HubError, HubHandle};
    use crate::model::{
        MemberKind, RoomId, Route, SessionId, SessionOrigin, SessionRowId, StopReason, TurnId,
    };
    use crate::store::NewTurn;

    /// The room of `Fixture::with_moderator` and one open session row of
    /// `impl`.
    struct Room {
        fixture: Fixture,
        session: SessionRowId,
        hub: HubHandle,
        _rx: tokio::sync::mpsc::Receiver<crate::hub::HubCommand>,
    }

    /// A stored row: its kind and its payload.
    type Row = (TurnEventKind, Value);

    fn text(text: &str) -> Row {
        (TurnEventKind::Text, json!({ "text": text }))
    }

    fn tool_call(id: &str, name: &str, input: Value) -> Row {
        (
            TurnEventKind::ToolCall,
            json!({ "id": id, "name": name, "input": input }),
        )
    }

    fn tool_result(id: &str, ok: bool, summary: &str) -> Row {
        (
            TurnEventKind::ToolResult,
            json!({ "id": id, "ok": ok, "summary": summary }),
        )
    }

    fn permission(tool: &str, decision: &str, by: &str) -> Row {
        (
            TurnEventKind::Permission,
            json!({ "approval": "a-1", "tool": tool, "decision": decision, "by": by }),
        )
    }

    fn steered(text: &str) -> Row {
        (
            TurnEventKind::Steered,
            json!({ "inputId": "i-1", "text": text }),
        )
    }

    /// #459, issue 5 (c): the text of a subagent.
    fn subagent_text(parent: &str, text: &str) -> Row {
        (
            TurnEventKind::Text,
            json!({ "text": text, "parent": parent }),
        )
    }

    /// #459, issue 5 (b): a plan of `(step, status)` pairs.
    fn plan(explanation: Option<&str>, steps: &[(&str, &str)]) -> Row {
        let steps: Vec<Value> = steps
            .iter()
            .map(|(step, status)| json!({ "step": step, "status": status }))
            .collect();
        (
            TurnEventKind::Plan,
            json!({ "explanation": explanation, "steps": steps }),
        )
    }

    fn error(message: &str) -> Row {
        (
            TurnEventKind::Error,
            json!({ "message": message, "kind": "other", "recoverable": true }),
        )
    }

    impl Room {
        async fn new() -> Self {
            let fixture = Fixture::with_moderator().await;
            let session = open_session(&fixture, &fixture.implementer.id).await;
            let (hub, rx) = hub();
            Self {
                fixture,
                session,
                hub,
                _rx: rx,
            }
        }

        fn store(&self) -> &Store {
            &self.fixture.store
        }

        /// Writes one turn of `impl` with `rows` (`idx` 0, 1, ...). An
        /// ended turn is `completed`.
        async fn turn(&self, input: &str, rows: &[Row], ended: bool) -> TurnId {
            let supervisor = self.store().supervisor();
            let id = TurnId::new_v7();
            supervisor
                .begin_turn(&NewTurn {
                    id: id.clone(),
                    member: self.fixture.implementer.id.clone(),
                    session: self.session.clone(),
                    trigger: crate::model::TurnTrigger::Delivery,
                    input: input.to_owned(),
                })
                .await
                .unwrap();
            for (idx, (kind, payload)) in rows.iter().enumerate() {
                supervisor
                    .append_turn_event(&id, u32::try_from(idx).unwrap(), *kind, payload)
                    .await
                    .unwrap();
            }
            if ended {
                supervisor
                    .end_turn(&id, StopReason::Completed, None)
                    .await
                    .unwrap();
            }
            id
        }

        /// Adds a row to a turn.
        async fn append(&self, turn: &TurnId, idx: u32, (kind, payload): Row) {
            self.store()
                .supervisor()
                .append_turn_event(turn, idx, kind, &payload)
                .await
                .unwrap();
        }

        /// Ends a turn as `completed`.
        async fn end(&self, turn: &TurnId) {
            self.store()
                .supervisor()
                .end_turn(turn, StopReason::Completed, None)
                .await
                .unwrap();
        }

        /// `read_turns` as the moderator `lead`.
        async fn call(&self, args: Value) -> Result<Value, ToolError> {
            let lead = self.fixture.moderator.as_ref().unwrap();
            call(
                &self.hub,
                self.store(),
                &self.fixture.tokens,
                &self.fixture.member_ref(lead),
                READ_TURNS,
                args,
            )
            .await
        }

        async fn ok(&self, args: Value) -> Value {
            let answer = self.call(args.clone()).await;
            answer.unwrap_or_else(|error| panic!("{args}: {}", error.message))
        }

        async fn err(&self, args: Value) -> String {
            match self.call(args.clone()).await {
                Ok(value) => panic!("{args}: {value}"),
                Err(error) => error.message,
            }
        }

        /// The live token of a new token of `impl`.
        fn live_token(&self) -> String {
            let url = self
                .fixture
                .tokens
                .issue(&self.fixture.member_ref(&self.fixture.implementer))
                .unwrap();
            url.expose()
                .strip_prefix("http://127.0.0.1:9/mcp/")
                .unwrap()
                .to_owned()
        }
    }

    async fn open_session(fixture: &Fixture, member: &crate::model::MemberId) -> SessionRowId {
        fixture
            .store
            .supervisor()
            .open_session(
                member,
                &SessionId::new_v7(),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap()
    }

    fn turn_ids(answer: &Value) -> Vec<String> {
        answer["turns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|turn| turn["turn"].as_str().unwrap().to_owned())
            .collect()
    }

    fn row_numbers(turn: &Value) -> Vec<u64> {
        turn["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["row"].as_u64().unwrap())
            .collect()
    }

    fn strings(ids: &[TurnId]) -> Vec<String> {
        ids.iter().map(|id| id.as_str().to_owned()).collect()
    }

    /// The note without its part for a turn that still runs, and that
    /// part.
    fn split_running(note: &str) -> (&str, Option<&str>) {
        match note.find(" still runs: ") {
            None => (note, None),
            Some(at) => {
                let start = note[..at].rfind("the turn \"").unwrap();
                (&note[..start], Some(&note[start..]))
            }
        }
    }

    /// The calls of a note, but the part for a turn that still runs: each
    /// `read_turns with <fields> for`, as JSON arguments.
    fn note_calls(note: &str) -> Vec<Value> {
        calls_of(split_running(note).0)
    }

    /// The two calls of the part of a note for a turn that still runs: the
    /// call for its next rows, and the call for the later turns.
    fn running_calls(note: &str) -> Option<(Value, Value)> {
        let mut calls = calls_of(split_running(note).1?);
        assert_eq!(calls.len(), 2, "{note}");
        let later = calls.pop().unwrap();
        Some((calls.pop().unwrap(), later))
    }

    fn calls_of(note: &str) -> Vec<Value> {
        let mut calls = Vec::new();
        let mut rest = note;
        while let Some(start) = rest.find("read_turns with ") {
            let after = &rest[start + "read_turns with ".len()..];
            let end = after.find(" for ").unwrap();
            let mut args = serde_json::Map::new();
            for field in after[..end].split(", ") {
                let (name, value) = field.split_once(": ").unwrap();
                args.insert(name.to_owned(), serde_json::from_str(value).unwrap());
            }
            calls.push(Value::Object(args));
            rest = &after[end..];
        }
        calls
    }

    /// Checks the size rules of one answer (section 5.3), and returns its
    /// size: valid JSON within `MAX_RESULT_BYTES`, at least one head, at
    /// least one row when `rows` is true, the heads and rows within the
    /// budget unless the answer is one head and one row, and each field
    /// within its cut.
    fn check_answer(answer: &Value, full: bool, rows: bool) -> usize {
        let text = answer.to_string();
        assert!(text.len() <= MAX_RESULT_BYTES, "{}", text.len());
        assert_eq!(&serde_json::from_str::<Value>(&text).unwrap(), answer);
        let turns = answer["turns"].as_array().unwrap();
        assert!(!turns.is_empty(), "at least one head");
        let mut used = 0;
        let mut count = 0;
        for turn in turns {
            let mut head = turn.clone();
            let turn_rows = head
                .as_object_mut()
                .unwrap()
                .remove("rows")
                .unwrap()
                .as_array()
                .unwrap()
                .clone();
            assert!(size_of(&head) <= MAX_HEAD_BYTES, "{}", size_of(&head));
            used += size_of(&head);
            count += 1 + turn_rows.len();
            assert_eq!(head.get("input").is_some(), full, "{head}");
            if let Some(input) = head.get("input") {
                assert!(json_len(input["text"].as_str().unwrap()) <= FULL_FIELD_BYTES);
            }
            for row in &turn_rows {
                assert!(size_of(row) <= MAX_ROW_BYTES, "{}", size_of(row));
                used += size_of(row);
                let limit = match (row["kind"].as_str().unwrap(), full) {
                    (_, true) => FULL_FIELD_BYTES,
                    ("text", false) => BRIEF_TEXT_BYTES,
                    (_, false) => BRIEF_FIELD_BYTES,
                };
                for field in ["text", "input", "result"] {
                    if let Some(value) = row.get(field) {
                        assert!(json_len(value.as_str().unwrap()) <= limit, "{row}");
                    }
                }
            }
        }
        if rows {
            assert!(count >= 2, "at least one row: {text}");
        }
        assert!(
            count <= 2 || used <= TURN_BUDGET_BYTES,
            "the budget: {used} bytes"
        );
        text.len()
    }

    /// Reads from `first` and each call of each note. Returns each row as
    /// (turn, row), in the order of the answers, and the largest answer.
    /// No row may come two times.
    async fn follow(room: &Room, first: Value, rows: bool) -> (Vec<(String, u64)>, usize) {
        let full = first["detail"] == "full";
        let mut seen = Vec::new();
        let mut largest = 0;
        let mut calls = VecDeque::from([first]);
        let mut answers = 0;
        while let Some(args) = calls.pop_front() {
            answers += 1;
            assert!(answers < 500, "the notes end");
            let answer = room.ok(args.clone()).await;
            largest = largest.max(check_answer(&answer, full, rows));
            for turn in answer["turns"].as_array().unwrap() {
                let id = turn["turn"].as_str().unwrap().to_owned();
                for row in row_numbers(turn) {
                    seen.push((id.clone(), row));
                }
            }
            match answer.get("note") {
                None => assert!(answer.get("left_out").is_none(), "{answer}"),
                Some(note) => {
                    let note = note.as_str().unwrap();
                    let next = note_calls(note);
                    // `left_out` comes with each call for a part that is
                    // left out.
                    assert_eq!(answer.get("left_out").is_some(), !next.is_empty(), "{note}");
                    // The call for the next rows of a turn that still runs
                    // is checked, not followed: the turn does not grow here.
                    if let Some((running, _)) = running_calls(note) {
                        check_running(&answer, &running);
                    } else {
                        assert!(!next.is_empty(), "{note}");
                    }
                    for call in next {
                        assert_eq!(call.get("detail").is_some(), full, "{note}");
                        calls.push_back(call);
                    }
                }
            }
        }
        let unique: HashSet<&(String, u64)> = seen.iter().collect();
        assert_eq!(unique.len(), seen.len(), "no row comes two times");
        (seen, largest)
    }

    /// The call for the next rows of a turn that still runs names the
    /// newest turn of the answer, which is running, and the row after its
    /// last given row.
    fn check_running(answer: &Value, running: &Value) {
        let newest = answer["turns"].as_array().unwrap().last().unwrap();
        assert_eq!(newest["state"], "running", "{answer}");
        assert_eq!(running["turn"], newest["turn"], "{answer}");
        if let Some(last) = row_numbers(newest).last() {
            assert_eq!(running["from_row"], last + 1, "{answer}");
        }
    }

    /// Each (turn, row) of `turns`, which have `rows` rows each.
    fn each_row(turns: &[(TurnId, usize)]) -> HashSet<(String, u64)> {
        turns
            .iter()
            .flat_map(|(id, rows)| (0..*rows).map(move |row| (id.as_str().to_owned(), row as u64)))
            .collect()
    }

    #[test]
    fn json_len_is_the_size_that_serde_json_writes() {
        let mut chars: Vec<char> = (0_u32..0x80).filter_map(char::from_u32).collect();
        chars.extend([
            'é', '日', '😀', '\u{2028}', '\u{2029}', '\u{feff}', '\u{7f}',
        ]);
        for c in &chars {
            let text = c.to_string();
            assert_eq!(
                json_len(&text),
                serde_json::to_string(&text).unwrap().len(),
                "{c:?}"
            );
        }
        let all: String = chars.iter().collect();
        assert_eq!(json_len(&all), serde_json::to_string(&all).unwrap().len());
    }

    /// The cut over many sizes and texts (multi-byte characters, quotes,
    /// backslashes and control characters, which grow in JSON): the JSON of
    /// the start fits, it ends at a character boundary, the next character
    /// does not fit, and the count is the rest of the text.
    #[test]
    fn the_cut_keeps_the_longest_start_that_fits_at_a_character_boundary() {
        let pieces = [
            "x",
            "é",
            "日",
            "😀",
            "\"",
            "\\",
            "\n",
            "\u{1}",
            "a\"é\\\u{2}日",
        ];
        for piece in pieces {
            for repeat in [0, 1, 2, 3, 100, 341, 512, 1000, 3000, 9000] {
                let text = piece.repeat(repeat);
                for limit in [2, 3, 7, 100, 1023, 1024, 4096, 16 * 1024] {
                    let (start, left) = cut(&text, limit);
                    assert!(text.starts_with(start));
                    assert_eq!(start.len() + left, text.len());
                    let written = serde_json::to_string(start).unwrap();
                    assert!(written.len() <= limit, "{piece:?} {repeat} {limit}");
                    if let Some(next) = text[start.len()..].chars().next() {
                        assert!(written.len() + json_char_len(next) > limit);
                    } else {
                        assert_eq!(left, 0);
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn each_argument_error_has_its_reason() {
        let room = Room::new().await;
        let id = room.turn("in", &[text("a")], true).await;
        let id = id.as_str();
        let cases = [
            (json!({}), "missing field `member`"),
            (json!({"member": 7}), "member must be a string"),
            (json!({"member": null}), "member must be a string"),
            (
                json!({"member": "impl", "turns": 0}),
                "turns must be from 1 to 20",
            ),
            (
                json!({"member": "impl", "turns": 21}),
                "turns must be from 1 to 20",
            ),
            (
                json!({"member": "impl", "turns": "3"}),
                "turns must be an integer",
            ),
            (
                json!({"member": "impl", "turns": 2.5}),
                "turns must be an integer",
            ),
            (
                json!({"member": "impl", "before_turn": 1}),
                "before_turn must be a string",
            ),
            (
                json!({"member": "impl", "after_turn": null}),
                "after_turn must be a string",
            ),
            (
                json!({"member": "impl", "turn": []}),
                "turn must be a string",
            ),
            (
                json!({"member": "impl", "before_turn": id, "after_turn": id}),
                "give at most one of before_turn, after_turn and turn",
            ),
            (
                json!({"member": "impl", "turn": id, "after_turn": id}),
                "give at most one of before_turn, after_turn and turn",
            ),
            (
                json!({"member": "impl", "from_row": 1}),
                "from_row and to_row need turn",
            ),
            (
                json!({"member": "impl", "after_turn": id, "to_row": 2}),
                "from_row and to_row need turn",
            ),
            (
                json!({"member": "impl", "turn": id, "from_row": -1}),
                "from_row must be from 0 to 4294967295",
            ),
            (
                json!({"member": "impl", "turn": id, "from_row": 4_294_967_296_i64}),
                "from_row must be from 0 to 4294967295",
            ),
            (
                json!({"member": "impl", "turn": id, "to_row": 0}),
                "to_row must be from 1 to 4294967295",
            ),
            (
                json!({"member": "impl", "turn": id, "from_row": 3, "to_row": 3}),
                "from_row must be less than to_row",
            ),
            (
                json!({"member": "impl", "detail": "all"}),
                "detail must be brief or full",
            ),
            (
                json!({"member": "impl", "detail": 1}),
                "detail must be a string",
            ),
            (
                json!({"member": "impl", "limit": 3}),
                "unknown field `limit`",
            ),
            (json!("impl"), "the arguments must be a JSON object"),
        ];
        for (args, reason) in cases {
            let error = room.err(args.clone()).await;
            assert!(
                error.starts_with("invalid arguments: ") && error.contains(reason),
                "{args}: {error}"
            );
        }
        // An integer with a fraction part of zero is an integer.
        let answer = room.ok(json!({"member": "impl", "turns": 2.0})).await;
        assert_eq!(turn_ids(&answer), [id]);
    }

    /// A turn ID that is not a turn of the target: unknown, or a turn of
    /// another member.
    #[tokio::test]
    async fn a_turn_of_another_member_is_an_argument_error() {
        let room = Room::new().await;
        room.turn("in", &[text("a")], true).await;
        let reviewer = &room.fixture.reviewer;
        let of_reviewer = open_session(&room.fixture, &reviewer.id).await;
        let other = TurnId::new_v7();
        room.store()
            .supervisor()
            .begin_turn(&NewTurn {
                id: other.clone(),
                member: reviewer.id.clone(),
                session: of_reviewer,
                trigger: crate::model::TurnTrigger::Delivery,
                input: String::new(),
            })
            .await
            .unwrap();
        for field in ["before_turn", "after_turn", "turn"] {
            for id in [other.as_str(), "no-such-turn"] {
                let error = room.err(json!({"member": "impl", field: id})).await;
                assert_eq!(
                    error,
                    format!("invalid arguments: \"{id}\" is not a turn of \"impl\""),
                    "{field}"
                );
            }
        }
        // The reviewer can be read, with its turn.
        let answer = room
            .ok(json!({"member": "reviewer", "turn": other.as_str()}))
            .await;
        assert_eq!(turn_ids(&answer), [other.as_str()]);
    }

    /// The target rules (section 5.4): an active agent of the room of the
    /// token, the moderator itself too. The human, a removed agent, an
    /// unknown name and a member of another room get `UnknownMember` with
    /// the active agents.
    #[tokio::test]
    async fn the_target_is_an_active_agent_of_the_room() {
        let mut room = Room::new().await;
        let mut beta = room.fixture.room.clone();
        beta.id = RoomId::new_v7();
        beta.name = "beta".into();
        let foreign = member(&beta, "foreign", MemberKind::Agent);
        room.fixture
            .writer
            .create_room(&beta, &[member(&beta, "human", MemberKind::Human), foreign])
            .await
            .unwrap();
        let agents: Vec<String> = ["impl", "reviewer", "lead"].map(String::from).to_vec();
        for name in ["human", "old", "nobody", "foreign", ""] {
            let error = room.err(json!({"member": name})).await;
            let expected = HubError::UnknownMember {
                name: name.into(),
                members: agents.clone(),
            };
            assert_eq!(error, expected.to_string(), "{name}");
        }
        // The moderator reads itself, also with a leading `@`.
        for name in ["lead", "@lead"] {
            let answer = room.ok(json!({"member": name})).await;
            assert_eq!(
                answer,
                json!({"member": "lead", "state": "idle", "turns": []})
            );
        }
        let answer = room.ok(json!({"member": "@reviewer"})).await;
        assert_eq!(answer["member"], "reviewer");
    }

    /// An agent that is not the moderator gets `NotModerator`
    /// (`tools::call`), and nothing is read.
    #[tokio::test]
    async fn only_the_moderator_reads_turns() {
        let room = Room::new().await;
        for caller in [&room.fixture.implementer, &room.fixture.reviewer] {
            let error = call(
                &room.hub,
                room.store(),
                &room.fixture.tokens,
                &room.fixture.member_ref(caller),
                READ_TURNS,
                json!({"member": "impl"}),
            )
            .await
            .unwrap_err();
            assert_eq!(error.message, HubError::NotModerator.to_string());
        }
    }

    /// Each cursor, the default count, the row range of `turn`, and the
    /// order: oldest first, rows in row order.
    #[tokio::test]
    async fn each_cursor_reads_its_turns() {
        let room = Room::new().await;
        let mut ids = Vec::new();
        for index in 0..5 {
            let rows = [text(&format!("t{index} r0")), text(&format!("t{index} r1"))];
            ids.push(room.turn(&format!("input {index}"), &rows, true).await);
        }
        let ids = strings(&ids);
        let room = &room;
        let read = |args: Value| async move { turn_ids(&room.ok(args).await) };
        assert_eq!(read(json!({"member": "impl"})).await, ids[2..5]);
        assert_eq!(read(json!({"member": "impl", "turns": 2})).await, ids[3..5]);
        assert_eq!(read(json!({"member": "impl", "turns": 20})).await, ids);
        assert_eq!(
            read(json!({"member": "impl", "before_turn": ids[3], "turns": 2})).await,
            ids[1..3]
        );
        assert_eq!(
            read(json!({"member": "impl", "before_turn": ids[0]})).await,
            Vec::<String>::new()
        );
        assert_eq!(
            read(json!({"member": "impl", "after_turn": ids[1], "turns": 2})).await,
            ids[2..4]
        );
        assert_eq!(
            read(json!({"member": "impl", "after_turn": ids[4]})).await,
            Vec::<String>::new()
        );
        for (args, rows) in [
            (json!({"member": "impl", "turn": ids[2]}), vec![0, 1]),
            (
                json!({"member": "impl", "turn": ids[2], "from_row": 1}),
                vec![1],
            ),
            (
                json!({"member": "impl", "turn": ids[2], "to_row": 1}),
                vec![0],
            ),
            (
                json!({"member": "impl", "turn": ids[2], "from_row": 0, "to_row": 9}),
                vec![0, 1],
            ),
            (
                json!({"member": "impl", "turn": ids[2], "from_row": 5}),
                vec![],
            ),
        ] {
            let answer = room.ok(args.clone()).await;
            assert_eq!(turn_ids(&answer), [ids[2].clone()], "{args}");
            assert_eq!(row_numbers(&answer["turns"][0]), rows, "{args}");
            assert!(answer.get("left_out").is_none(), "{args}");
        }
        let answer = room.ok(json!({"member": "impl", "turn": ids[2]})).await;
        assert_eq!(answer["turns"][0]["rows"][1]["text"], "t2 r1");
    }

    /// The fields of section 5.2: the head, each row kind, no approval ID
    /// and no input ID, and the input only with `full`.
    #[tokio::test]
    async fn the_answer_has_the_fields_of_the_design() {
        let room = Room::new().await;
        let rows = [
            text("I run the tests."),
            tool_call("toolu_1", "Bash", json!({"command": "cargo test"})),
            tool_result("toolu_1", false, "1 failed"),
            permission("Bash", "denied", "app"),
            steered("stop and report"),
            error("the CLI said no"),
        ];
        let first = room.turn("the task", &rows, true).await;
        let second = room.turn("next", &[], false).await;
        // A new session row: its first turn starts a session.
        room.store()
            .supervisor()
            .end_session(&room.session)
            .await
            .unwrap();
        let session = open_session(&room.fixture, &room.fixture.implementer.id).await;
        let mut room = room;
        room.session = session;
        let third = room.turn("after the restart", &[], true).await;
        let answer = room.ok(json!({"member": "impl"})).await;
        assert_eq!(answer["member"], "impl");
        assert_eq!(answer["state"], "idle");
        assert!(answer.get("left_out").is_none() && answer.get("note").is_none());
        let turns = answer["turns"].as_array().unwrap();
        assert_eq!(turns.len(), 3);
        let head = |turn: &Value| {
            let mut turn = turn.clone();
            turn.as_object_mut().unwrap().remove("rows");
            turn.as_object_mut().unwrap().remove("seconds");
            turn
        };
        assert_eq!(
            head(&turns[0]),
            json!({
                "turn": first.as_str(), "trigger": "delivery", "state": "completed",
                "new_session": true, "input_bytes": 8,
            })
        );
        assert_eq!(turns[1]["state"], "running");
        assert_eq!(turns[1]["new_session"], false);
        assert_eq!(turns[1]["turn"], second.as_str());
        assert!(turns[1]["seconds"].as_u64().is_some());
        assert_eq!(turns[2]["turn"], third.as_str());
        assert_eq!(turns[2]["new_session"], true);
        assert_eq!(
            turns[0]["rows"],
            json!([
                { "row": 0, "kind": "text", "text": "I run the tests.", "cut": 0 },
                { "row": 1, "kind": "tool_call", "id": "toolu_1", "name": "Bash",
                  "input": "{\"command\":\"cargo test\"}", "cut": 0 },
                { "row": 2, "kind": "tool_result", "id": "toolu_1", "ok": false,
                  "result": "1 failed", "cut": 0 },
                { "row": 3, "kind": "permission", "tool": "Bash", "decision": "denied",
                  "by": "app" },
                { "row": 4, "kind": "steered", "text": "stop and report", "cut": 0 },
                { "row": 5, "kind": "error", "text": "the CLI said no", "cut": 0 },
            ])
        );
        let full = room.ok(json!({"member": "impl", "detail": "full"})).await;
        assert_eq!(
            full["turns"][0]["input"],
            json!({"text": "the task", "cut": 0})
        );
        assert_eq!(full["turns"][0]["rows"], turns[0]["rows"]);
    }

    /// #459, issue 5 (b) and (c): a `plan` row with its fields, and a text
    /// row of a subagent with `parent`. Each text is redacted.
    #[tokio::test]
    async fn a_plan_row_and_the_text_of_a_subagent_have_their_fields() {
        let room = Room::new().await;
        let token = room.live_token();
        // Review P2-3 of PR #475: a live token in the explanation (with the
        // path of the bus URL) and in a step (bare). The tool redacts each
        // text of a plan, also when the stored row has the token.
        let explanation = format!("the order, see http://127.0.0.1:4100/mcp/{token} now");
        let write = format!("write {token}");
        // A long explanation leaves no room in `brief` for the step after
        // it: `cut` counts the redacted bytes of that step.
        let long = "e".repeat(1000);
        let left = format!("w {token}");
        let rows = [
            text("I start a subagent."),
            tool_call("toolu_task", "Task", json!({"prompt": "look"})),
            subagent_text("toolu_task", &format!("found {token}")),
            plan(
                Some(&explanation),
                &[
                    ("read", "completed"),
                    (&write, "in_progress"),
                    ("ship", "pending"),
                ],
            ),
            plan(None, &[]),
            plan(Some(&long), &[(&left, "pending")]),
        ];
        room.turn("the task", &rows, true).await;
        for detail in ["brief", "full"] {
            let answer = room.ok(json!({"member": "impl", "detail": detail})).await;
            check_answer(&answer, detail == "full", true);
            let rows = answer["turns"][0]["rows"].as_array().unwrap();
            assert_eq!(rows[0].get("parent"), None);
            assert_eq!(
                rows[2],
                json!({ "row": 2, "kind": "text", "text": "found <token>", "cut": 0,
                    "parent": "toolu_task" })
            );
            assert_eq!(
                rows[3],
                json!({ "row": 3, "kind": "plan",
                    "explanation": "the order, see http://127.0.0.1:4100/mcp/<token> now",
                    "steps": [
                        { "step": "read", "status": "completed" },
                        { "step": "write <token>", "status": "in_progress" },
                        { "step": "ship", "status": "pending" }],
                    "cut": 0 })
            );
            assert_eq!(
                rows[4],
                json!({ "row": 4, "kind": "plan", "explanation": null, "steps": [], "cut": 0 })
            );
            if detail == "brief" {
                assert_eq!(
                    rows[5],
                    json!({ "row": 5, "kind": "plan", "explanation": long, "steps": [],
                        "cut": "w <token>".len(), "steps_left": 1 })
                );
            } else {
                assert_eq!(
                    rows[5],
                    json!({ "row": 5, "kind": "plan", "explanation": long,
                        "steps": [{ "step": "w <token>", "status": "pending" }], "cut": 0 })
                );
            }
            assert!(!answer.to_string().contains(&token));
        }
    }

    /// #490: a stored result of 256 KiB gives the same answer as before: the
    /// start of the redacted text, and the count of each byte after it. The
    /// token is at the end of the part that an answer can give.
    #[tokio::test]
    async fn a_large_result_counts_each_byte_that_is_left_out() {
        let room = Room::new().await;
        let token = room.live_token();
        let head = "r".repeat(FULL_FIELD_BYTES - 40);
        let summary = format!("{head}{token}{}", "z".repeat(256 * 1024));
        let redacted = summary.replace(&token, "<token>");
        room.turn("the task", &[tool_result("toolu_1", true, &summary)], true)
            .await;
        for (detail, limit) in [("brief", BRIEF_FIELD_BYTES), ("full", FULL_FIELD_BYTES)] {
            let answer = room.ok(json!({"member": "impl", "detail": detail})).await;
            check_answer(&answer, detail == "full", true);
            let row = &answer["turns"][0]["rows"][0];
            let given = row["result"].as_str().unwrap();
            assert_eq!(given.len(), limit - 2);
            assert!(redacted.starts_with(given));
            assert_eq!(row["cut"], redacted.len() - given.len());
        }
    }

    /// #490: the thinking summary is for the user only. No answer has its
    /// text, a row of its kind, or a count of it. The numbers of the other
    /// rows stay.
    #[tokio::test]
    async fn no_answer_holds_the_thinking_summary() {
        let room = Room::new().await;
        let thinking = |text: &str| -> Row { (TurnEventKind::Thinking, json!({ "text": text })) };
        let secret = "private".repeat(4000);
        let id = room
            .turn(
                "the task",
                &[
                    thinking(&secret),
                    text("one"),
                    thinking(&secret),
                    thinking("private end"),
                    text("two"),
                    thinking("private end"),
                ],
                true,
            )
            .await;
        let only = room.turn("think", &[thinking("private")], true).await;
        for args in [
            json!({"member": "impl"}),
            json!({"member": "impl", "detail": "full"}),
            json!({"member": "impl", "turn": id.as_str()}),
            json!({"member": "impl", "turn": id.as_str(), "from_row": 2, "detail": "full"}),
            json!({"member": "impl", "turn": only.as_str(), "detail": "full"}),
        ] {
            let answer = room.ok(args.clone()).await;
            let text = answer.to_string();
            assert!(!text.contains("private"), "{args}: {text}");
            assert!(!text.contains("thinking"), "{args}: {text}");
        }
        let answer = room.ok(json!({"member": "impl"})).await;
        assert_eq!(row_numbers(&answer["turns"][0]), [1, 4]);
        assert_eq!(row_numbers(&answer["turns"][1]), Vec::<u64>::new());
    }

    /// #459, issue 5 (b): the explanation and the steps of a plan together
    /// have at most the JSON size of one field. The last given step is cut;
    /// `steps_left` counts the steps that are left out whole, and `cut` the
    /// bytes of each text that the answer leaves out.
    #[tokio::test]
    async fn a_long_plan_is_cut_to_the_size_of_one_field() {
        let room = Room::new().await;
        let step = "s".repeat(1000);
        let steps: Vec<(&str, &str)> = (0..50).map(|_| (step.as_str(), "pending")).collect();
        let explanation = "e".repeat(800);
        room.turn("the task", &[plan(Some(&explanation), &steps)], true)
            .await;
        for (detail, limit) in [("brief", BRIEF_FIELD_BYTES), ("full", FULL_FIELD_BYTES)] {
            let answer = room.ok(json!({"member": "impl", "detail": detail})).await;
            check_answer(&answer, detail == "full", true);
            let row = &answer["turns"][0]["rows"][0];
            let given = row["explanation"].to_string().len() + row["steps"].to_string().len();
            assert!(given <= limit + 2, "{detail}: {given}");
            let shown: usize = row["explanation"].as_str().unwrap().len()
                + row["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|step| step["step"].as_str().unwrap().len())
                    .sum::<usize>();
            let stored = explanation.len() + 50 * step.len();
            assert_eq!(
                row["cut"].as_u64().unwrap() as usize,
                stored - shown,
                "{detail}"
            );
            let given_steps = row["steps"].as_array().unwrap().len();
            assert_eq!(
                row["steps_left"].as_u64().unwrap() as usize,
                50 - given_steps,
                "{detail}"
            );
            assert!(given_steps < 50, "{detail}");
        }
    }

    /// The cuts of `brief` and `full` (section 5.2), also for a field of
    /// only control characters, which take 6 bytes each in JSON.
    #[tokio::test]
    async fn brief_and_full_cut_each_field_to_its_json_size() {
        let room = Room::new().await;
        let control = "\u{1}".repeat(5000);
        let accents = "é".repeat(10_000);
        let rows = [
            text(&control),
            text(&accents),
            tool_call("t", "Write", json!({ "content": accents })),
            tool_result("t", true, &control),
            steered(&accents),
            error(&control),
        ];
        let id = room.turn(&accents.repeat(2), &rows, true).await;
        for (detail, text_limit, field_limit) in [
            ("brief", BRIEF_TEXT_BYTES, BRIEF_FIELD_BYTES),
            ("full", FULL_FIELD_BYTES, FULL_FIELD_BYTES),
        ] {
            let answer = room.ok(json!({"member": "impl", "detail": detail})).await;
            check_answer(&answer, detail == "full", true);
            let turn = &answer["turns"][0];
            assert_eq!(turn["turn"], id.as_str());
            assert_eq!(turn["input_bytes"], 40_000);
            for row in turn["rows"].as_array().unwrap() {
                let (field, stored) = match row["kind"].as_str().unwrap() {
                    "tool_call" => ("input", json!({ "content": accents }).to_string()),
                    "tool_result" => ("result", control.clone()),
                    "error" => ("text", control.clone()),
                    _ if row["row"] == 0 => ("text", control.clone()),
                    _ => ("text", accents.clone()),
                };
                let given = row[field].as_str().unwrap();
                let limit = if row["kind"] == "text" {
                    text_limit
                } else {
                    field_limit
                };
                assert!(stored.starts_with(given), "{row}");
                assert_eq!(
                    row["cut"].as_u64().unwrap() as usize,
                    stored.len() - given.len()
                );
                let written = serde_json::to_string(given).unwrap().len();
                assert!(
                    written <= limit && written + 6 > limit,
                    "{detail}: {written} {row}"
                );
            }
            if detail == "full" {
                let input = &turn["input"];
                let given = input["text"].as_str().unwrap();
                assert_eq!(given.len(), (FULL_FIELD_BYTES - 2) / 2 * 2);
                assert_eq!(
                    input["cut"].as_u64().unwrap() as usize,
                    40_000 - given.len()
                );
            }
        }
    }

    /// The test of section 11: 20 `full` turns with an input of 32 KiB
    /// each. Each answer is within `MAX_RESULT_BYTES` and has at least one
    /// head and one row, and the notes read each row once.
    #[tokio::test]
    async fn twenty_full_turns_with_large_inputs_fit_and_the_notes_read_the_rest() {
        let room = Room::new().await;
        let input = "\"q\\".repeat(32 * 1024 / 3);
        let mut turns = Vec::new();
        for index in 0..20 {
            let rows = [
                text(&format!("turn {index}: {}", "x".repeat(2000))),
                tool_call("t", "Bash", json!({ "command": "y".repeat(3000) })),
                tool_result("t", true, &"z".repeat(4000)),
            ];
            turns.push((room.turn(&input, &rows, true).await, rows.len()));
        }
        for first in [
            json!({"member": "impl", "turns": 20, "detail": "full"}),
            json!({"member": "impl", "after_turn": turns[0].0.as_str(), "turns": 20, "detail": "full"}),
        ] {
            let (seen, largest) = follow(&room, first.clone(), true).await;
            let mut expected = each_row(&turns);
            if first.get("after_turn").is_some() {
                expected = each_row(&turns[1..]);
            }
            assert_eq!(
                seen.into_iter().collect::<HashSet<_>>(),
                expected,
                "{first}"
            );
            eprintln!(
                "read_turns, 20 full turns of 32 KiB inputs: the largest answer has {largest} bytes"
            );
            assert!(largest <= MAX_RESULT_BYTES);
        }
        // The first answer has the newest turns, and its note names the
        // count and the oldest turn that it gives.
        let answer = room
            .ok(json!({"member": "impl", "turns": 20, "detail": "full"}))
            .await;
        let given = turn_ids(&answer);
        assert!(given.len() < 20 && !given.is_empty());
        assert_eq!(
            given,
            strings(
                &turns[20 - given.len()..]
                    .iter()
                    .map(|(id, _)| id.clone())
                    .collect::<Vec<_>>()
            )
        );
        assert_eq!(
            answer["left_out"],
            json!({"turns": 20 - given.len(), "rows": 0})
        );
        assert!(answer["note"].as_str().unwrap().contains(&format!(
            "before_turn: \"{}\", turns: {}, detail: \"full\" for the earlier turns",
            given[0],
            20 - given.len()
        )));
        // The note counts the turns that the call read, not its `turns`.
        let answer = room
            .ok(json!({"member": "impl", "before_turn": turns[5].0.as_str(), "turns": 20, "detail": "full"}))
            .await;
        let given = turn_ids(&answer).len();
        assert!(given < 5);
        assert!(
            answer["note"].as_str().unwrap().starts_with(&format!(
                "the answer has the newest {given} of the 5 turns that this call read"
            )),
            "{answer}"
        );
    }

    /// A newest turn that does not fit gives its head and its last rows,
    /// with a note that gives `turn`, `from_row: 0` and `to_row`. A forward
    /// read of a turn that does not fit gives its first rows, with a note
    /// that gives `from_row` and the same `to_row`.
    #[tokio::test]
    async fn a_turn_that_does_not_fit_is_cut_by_rows() {
        let room = Room::new().await;
        let older = room.turn("older", &[text("before")], true).await;
        let rows: Vec<Row> = (0..12)
            .map(|index| text(&format!("{index} {}", "w".repeat(20_000))))
            .collect();
        let id = room.turn("long", &rows, false).await;
        let all = vec![(older.clone(), 1), (id.clone(), rows.len())];

        let answer = room.ok(json!({"member": "impl", "detail": "full"})).await;
        check_answer(&answer, true, true);
        assert_eq!(turn_ids(&answer), [id.as_str()]);
        let given = row_numbers(&answer["turns"][0]);
        assert_eq!(*given.last().unwrap(), 11, "the last rows: {given:?}");
        let first = given[0];
        assert!(first > 0);
        assert_eq!(given, (first..12).collect::<Vec<_>>());
        assert_eq!(answer["left_out"], json!({"turns": 1, "rows": first}));
        let calls = note_calls(answer["note"].as_str().unwrap());
        assert_eq!(
            calls,
            [
                json!({"member": "impl", "turn": id.as_str(), "from_row": 0, "to_row": first, "detail": "full"}),
                json!({"member": "impl", "before_turn": id.as_str(), "turns": 1, "detail": "full"}),
            ]
        );
        // The long turn still runs: the note also gives its next rows.
        assert_eq!(
            running_calls(answer["note"].as_str().unwrap()),
            Some((
                json!({"member": "impl", "turn": id.as_str(), "from_row": 12, "detail": "full"}),
                json!({"member": "impl", "after_turn": id.as_str(), "detail": "full"}),
            ))
        );
        let (seen, _) = follow(&room, json!({"member": "impl", "detail": "full"}), true).await;
        assert_eq!(seen.into_iter().collect::<HashSet<_>>(), each_row(&all));

        // Forward: the first rows, and `from_row` with the same `to_row`.
        let answer = room
            .ok(json!({"member": "impl", "turn": id.as_str(), "from_row": 1, "to_row": 11, "detail": "full"}))
            .await;
        check_answer(&answer, true, true);
        let given = row_numbers(&answer["turns"][0]);
        assert_eq!(given[0], 1);
        let next = given.last().unwrap() + 1;
        assert!(next < 11);
        assert_eq!(answer["left_out"], json!({"turns": 0, "rows": 11 - next}));
        assert_eq!(
            note_calls(answer["note"].as_str().unwrap()),
            [
                json!({"member": "impl", "turn": id.as_str(), "from_row": next, "to_row": 11, "detail": "full"})
            ]
        );
        // `after_turn`: the turns after it, the cut turn, and the note for
        // its next rows. Each row once.
        let first = json!({"member": "impl", "after_turn": older.as_str(), "detail": "full"});
        let (seen, _) = follow(&room, first, true).await;
        assert_eq!(
            seen.into_iter().collect::<HashSet<_>>(),
            each_row(&all[1..])
        );
    }

    /// P1-1 of the review of PR #468: a turn that still runs. The answer
    /// gives its state and a note with the call for its next rows. The
    /// turn gets rows 2 to 4 and ends; the call of the note gives each new
    /// row once and the end, and `after_turn` then gives the later turns.
    #[tokio::test]
    async fn the_note_of_a_turn_that_still_runs_reads_its_next_rows() {
        let room = Room::new().await;
        let older = room.turn("older", &[text("done")], true).await;
        let id = room.turn("now", &[text("r0"), text("r1")], false).await;
        for detail in ["brief", "full"] {
            let answer = room.ok(json!({"member": "impl", "detail": detail})).await;
            assert_eq!(turn_ids(&answer), strings(&[older.clone(), id.clone()]));
            let newest = &answer["turns"][1];
            assert_eq!(newest["state"], "running");
            assert_eq!(row_numbers(newest), [0, 1]);
            assert!(answer.get("left_out").is_none(), "{answer}");
            let note = answer["note"].as_str().unwrap();
            assert!(note_calls(note).is_empty(), "{note}");
            let detail_field = if detail == "full" {
                json!("full")
            } else {
                Value::Null
            };
            let with_detail = |mut call: Value| {
                if !detail_field.is_null() {
                    call["detail"] = detail_field.clone();
                }
                call
            };
            assert_eq!(
                running_calls(note),
                Some((
                    with_detail(json!({"member": "impl", "turn": id.as_str(), "from_row": 2})),
                    with_detail(json!({"member": "impl", "after_turn": id.as_str()})),
                )),
                "{note}"
            );
        }
        let note = room.ok(json!({"member": "impl"})).await["note"].clone();
        let (next, later) = running_calls(note.as_str().unwrap()).unwrap();
        for idx in 2..5 {
            room.append(&id, idx, text(&format!("r{idx}"))).await;
        }
        room.end(&id).await;
        let answer = room.ok(next).await;
        assert_eq!(turn_ids(&answer), [id.as_str()]);
        assert_eq!(answer["turns"][0]["state"], "completed");
        assert_eq!(row_numbers(&answer["turns"][0]), [2, 3, 4]);
        assert!(answer.get("note").is_none() && answer.get("left_out").is_none());
        let newer = room.turn("newer", &[text("n0")], true).await;
        let answer = room.ok(later).await;
        assert_eq!(turn_ids(&answer), [newer.as_str()]);
        assert!(answer.get("note").is_none());
    }

    /// A turn that still runs and gets no new row: each answer gives the
    /// same valid call, and after the end of the turn the answer has no
    /// note. A turn with no row at all gets `from_row: 0`.
    #[tokio::test]
    async fn a_turn_that_still_runs_with_no_new_row_gives_the_same_valid_call() {
        let room = Room::new().await;
        let empty = room.turn("no rows yet", &[], false).await;
        let answer = room.ok(json!({"member": "impl"})).await;
        let (next, _) = running_calls(answer["note"].as_str().unwrap()).unwrap();
        assert_eq!(
            next,
            json!({"member": "impl", "turn": empty.as_str(), "from_row": 0})
        );
        room.end(&empty).await;

        let id = room.turn("now", &[text("r0"), text("r1")], false).await;
        let answer = room
            .ok(json!({"member": "impl", "after_turn": empty.as_str()}))
            .await;
        let (mut next, _) = running_calls(answer["note"].as_str().unwrap()).unwrap();
        assert_eq!(next["from_row"], 2);
        for _ in 0..3 {
            let answer = room.ok(next.clone()).await;
            assert_eq!(answer["turns"][0]["state"], "running");
            assert_eq!(row_numbers(&answer["turns"][0]), Vec::<u64>::new());
            let (again, _) = running_calls(answer["note"].as_str().unwrap()).unwrap();
            assert_eq!(again, next);
            next = again;
        }
        room.end(&id).await;
        let answer = room.ok(next).await;
        assert_eq!(answer["turns"][0]["state"], "completed");
        assert_eq!(row_numbers(&answer["turns"][0]), Vec::<u64>::new());
        assert!(answer.get("note").is_none(), "{answer}");
        // A call with `to_row` asks for a closed range: no note.
        let other = room.turn("again", &[text("r0")], false).await;
        let answer = room
            .ok(json!({"member": "impl", "turn": other.as_str(), "to_row": 1}))
            .await;
        assert!(answer.get("note").is_none(), "{answer}");
    }

    /// P2-1 of the review of PR #468: the rows that the answer cannot give
    /// get no JSON. 20 turns of 50 tool calls with inputs of 20 KB (about
    /// 20 MB): the rows that get their JSON have at most the budget and one
    /// row of JSON, not the JSON of each row of the read.
    #[tokio::test]
    async fn the_work_stops_at_the_budget() {
        let room = Room::new().await;
        let rows: Vec<Row> = (0..50)
            .map(|index| {
                tool_call(
                    &format!("c{index}"),
                    "Write",
                    json!({ "x": "v".repeat(20_000) }),
                )
            })
            .collect();
        for _ in 0..20 {
            room.turn("input", &rows, true).await;
        }
        let target = &room.fixture.implementer;
        for (args, cursor) in [
            (json!({"member": "impl", "turns": 20}), TurnCursor::Newest),
            (
                json!({"member": "impl", "turns": 20, "detail": "full"}),
                TurnCursor::Newest,
            ),
        ] {
            let args = Args::parse(args).unwrap();
            let pages = room
                .store()
                .turns_from(&target.id, &cursor, 20, 0, None)
                .await
                .unwrap();
            let maker = Maker {
                limits: Limits::of(args.full),
                tokens: &room.fixture.tokens,
                now: now_millis(),
                made: std::cell::Cell::new(0),
            };
            let answer = answer(target, &args, &pages, &maker);
            let given: usize = answer["turns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|turn| row_numbers(turn).len())
                .sum();
            assert!(given > 0 && given < 1000);
            assert!(
                maker.made.get() <= TURN_BUDGET_BYTES + MAX_ROW_BYTES,
                "{} bytes made, {given} rows given",
                maker.made.get()
            );
        }
    }

    /// The property of section 5.3 over many sizes, texts and turn counts,
    /// for both details and both directions: each answer within the
    /// limits, and the notes read each row once.
    #[tokio::test]
    async fn each_answer_fits_and_the_notes_read_each_row_once_over_many_sizes() {
        const SIZES: [usize; 12] = [
            0, 1, 100, 1000, 1023, 1024, 4000, 4096, 5000, 16_384, 20_000, 40_000,
        ];
        const PIECES: [&str; 8] = ["x", "é", "日", "😀", "\"", "\\", "\n", "\u{1}"];
        let mut largest = 0;
        for seed in 0..10_usize {
            let room = Room::new().await;
            let mut turns = Vec::new();
            for index in 0..(1 + seed % 6) {
                let count = (seed * 7 + index * 3) % 25;
                let rows: Vec<Row> = (0..count)
                    .map(|row| {
                        let size = SIZES[(seed + index + row) % SIZES.len()];
                        let piece = PIECES[(seed * 3 + row) % PIECES.len()];
                        let body = piece.repeat(size / piece.len());
                        match row % 5 {
                            0 => text(&body),
                            1 => tool_call(
                                "c",
                                &body.chars().take(4).collect::<String>(),
                                json!({ "x": body }),
                            ),
                            2 => tool_result("c", row % 2 == 0, &body),
                            3 => steered(&body),
                            _ => error(&body),
                        }
                    })
                    .collect();
                let input = PIECES[seed % PIECES.len()].repeat(SIZES[(seed + index) % SIZES.len()]);
                turns.push((room.turn(&input, &rows, index % 3 != 2).await, rows.len()));
            }
            for detail in ["brief", "full"] {
                let newest = json!({"member": "impl", "turns": 20, "detail": detail});
                let (seen, size) = follow(&room, newest, false).await;
                largest = largest.max(size);
                assert_eq!(
                    seen.iter().cloned().collect::<HashSet<_>>(),
                    each_row(&turns),
                    "{seed}"
                );
                if turns.len() > 1 {
                    let after = json!({"member": "impl", "after_turn": turns[0].0.as_str(), "turns": 20, "detail": detail});
                    let (seen, _) = follow(&room, after, false).await;
                    assert_eq!(
                        seen.into_iter().collect::<HashSet<_>>(),
                        each_row(&turns[1..]),
                        "{seed}"
                    );
                }
                // The order of the rows of one turn follows the row order.
                let mut last: HashMap<String, u64> = HashMap::new();
                let (seen, _) = follow(
                    &room,
                    json!({"member": "impl", "turn": turns[0].0.as_str(), "detail": detail}),
                    false,
                )
                .await;
                for (turn, row) in seen {
                    if let Some(before) = last.insert(turn, row) {
                        assert!(before < row);
                    }
                }
            }
        }
        eprintln!("read_turns, many sizes: the largest answer has {largest} bytes");
    }

    /// Section 5.4: each text that the tool gives has each live token
    /// replaced: with no path and with a path, in the turn input, a
    /// steered row, a text row, a tool name and input, a tool result, an
    /// error text and a permission row. The redaction comes before the
    /// cut, so a token at the place of a cut leaks no part of it.
    #[tokio::test]
    async fn each_text_has_each_live_token_replaced_also_at_a_cut() {
        let room = Room::new().await;
        let token = room.live_token();
        let bare = format!("bare {token} end");
        let path = format!("url http://127.0.0.1:4100/mcp/{token} end");
        // Without the redaction first, each cut below goes through the
        // token: the filler ends 20 bytes before the limit of its field.
        let at_cut = |limit: usize| format!("{} {token} tail", "y".repeat(limit - 2 - 20));
        let rows = [
            text(&bare),
            text(&path),
            text(&at_cut(BRIEF_TEXT_BYTES)),
            text(&at_cut(FULL_FIELD_BYTES)),
            steered(&bare),
            steered(&at_cut(BRIEF_FIELD_BYTES)),
            tool_call(
                &token,
                &format!("tool {token}"),
                json!({ "key": token, "url": path }),
            ),
            tool_call(
                "c",
                "Bash",
                json!({ "command": at_cut(BRIEF_FIELD_BYTES - 16) }),
            ),
            tool_result(&token, true, &bare),
            tool_result("c", true, &at_cut(BRIEF_FIELD_BYTES)),
            error(&path),
            error(&at_cut(FULL_FIELD_BYTES)),
            permission(&format!("tool {token}"), &token, &format!("by {token}")),
            // In JSON text the control character is `\u0001`: four more hex
            // characters before the token (P3-1 of the review of PR #468).
            tool_call("c", "Write", json!({ "k": format!("\u{1}{token}abcde") })),
        ];
        // The turn input: the two forms, then a token at the cut of the
        // input (with no redaction first).
        let start = format!("{bare} {path} ");
        let input = format!(
            "{start}{} {token} tail",
            "y".repeat(FULL_FIELD_BYTES - 2 - 20 - start.len())
        );
        room.turn(&input, &rows, true).await;
        // A part of the token as long as this is never given.
        let parts: Vec<&str> = (0..=token.len() - 12)
            .map(|start| &token[start..start + 12])
            .collect();
        for detail in ["brief", "full"] {
            let answer = room.ok(json!({"member": "impl", "detail": detail})).await;
            let text = answer.to_string();
            for part in &parts {
                assert!(
                    !text.contains(part),
                    "{detail}: a part of the token: {part}"
                );
            }
            assert!(text.contains("bare <token> end"), "{detail}");
            assert!(text.contains("/mcp/<token> end"), "{detail}");
            let rows = answer["turns"][0]["rows"].as_array().unwrap();
            assert_eq!(rows[6]["id"], "<token>");
            assert_eq!(rows[6]["name"], "tool <token>");
            assert_eq!(rows[12]["tool"], "tool <token>");
            assert_eq!(rows[12]["decision"], "<token>");
            assert_eq!(rows[12]["by"], "by <token>");
            assert_eq!(rows[13]["input"], "{\"k\":\"\\u0001<token>abcde\"}");
            if detail == "full" {
                let given = answer["turns"][0]["input"]["text"].as_str().unwrap();
                assert!(given.starts_with("bare <token> end url "), "{given}");
            }
        }
        // Without a live token the same text is given as it is stored.
        room.fixture.tokens.clear();
        let answer = room.ok(json!({"member": "impl"})).await;
        assert!(answer.to_string().contains(&bare));
    }
}
