// The rows of a turn (PRD 11.5; docs/design-agent-view.md, section 4.3).
// Pure functions: no React and no DOM.
//
// Each payload is JSON text from the store, and most of its text comes from
// an agent or a tool: it can be long, hold markup, or hold characters that
// hide other characters. A row holds the full stored text. Nothing here cuts
// a text (owner decision of 28 December 2026, #489). The view shows it only
// as text, never as markup of the app.
//
// The store can hold only a part of a text: a driver cuts a text above its
// limit before the supervisor writes the row. `storedText` finds the mark
// of such a cut, and the view says it in words.
//
// A page of the core gives only the first part of a long tool result (#490).
// `ToolResult.rest` then has the size of the other part, and the view reads the
// whole row (`wholeRows.ts`).
//
// To add a kind of row:
//
// 1. Add its form to `Row`.
// 2. Add its `case` to `readPiece`.
// 3. Add its `case` to `RowBody` in `RowItem.tsx`.
//
// The type check fails while step 3 is missing.

import type { ApprovalState } from "../../bindings/ApprovalState";
import type { PermissionBy } from "../../bindings/PermissionBy";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import type { TurnState } from "../../bindings/TurnState";
import type { TurnTrigger } from "../../bindings/TurnTrigger";
import { tokensText } from "../members/contextText";

/** The prefix of the bus tools (`mcp__room__send`, PRD 9). */
export const BUS_PREFIX = "mcp__room__";

/** The part of a text that is not in the store. `bytes` is `null` when the store does not have its size. */
export type Missing = { bytes: number | null };

/** A text of the store, in full. `missing` is not `null` when the store holds only its first part. */
export type StoredText = { text: string; missing: Missing | null };

/** One field of the input of a tool call. `name` is `null` for an input that is not an object. */
export type Field = { name: string | null; value: StoredText };

/**
 * The part of a tool result that the store has and that the page of the core
 * does not have: `idx` is the row to read, and `bytes` the size of the part.
 */
export type Rest = { idx: number; bytes: number };

/** The result of a tool call. `ok` is `null` when the payload does not say. `rest`: `output` is only the first part. */
export type ToolResult = { ok: boolean | null; output: StoredText; rest: Rest | null };

/** The status of a step of a plan. `other` for a status that this version does not know. */
export type PlanMark = "pending" | "in_progress" | "completed" | "other";

export type PlanItem = { step: StoredText; status: PlanMark };

/** One text of a subagent. */
export type SubagentText = { idx: number; text: StoredText };

/** The content of a row. */
type RowContent =
  /** The text of the agent. */
  | { kind: "text"; text: StoredText }
  /** #490: the summary of the thinking of the model, that a model of the vendor wrote. */
  | { kind: "thinking"; text: StoredText }
  | {
      kind: "tool";
      name: string;
      /** A bus tool (`mcp__room__*`): the view styles it apart. */
      bus: boolean;
      input: Field[];
      /** The result with the same call ID, or `null`. */
      result: ToolResult | null;
      /** The text rows of the subagent of this call (the rows with `parent` = the call ID), in order. */
      subagent: SubagentText[];
    }
  /** A result with no call before it in the turn. */
  | { kind: "result"; result: ToolResult }
  | { kind: "permission"; tool: string; bus: boolean; text: string }
  | { kind: "error"; text: StoredText }
  /**
   * M4 (docs/design-m4.md, section 7.7): an urgent message that the CLI took
   * into the turn. The text is the stored input with no marker. The row
   * comes at the end of the turn that took it, not at the time of the steer.
   */
  | { kind: "steered"; text: StoredText }
  /** A plan of the agent. Each update is the whole plan. */
  | { kind: "plan"; explanation: StoredText | null; steps: PlanItem[] }
  /** The text of a subagent whose tool call is not in the turn. */
  | { kind: "subagent"; parent: string; text: StoredText }
  /** A row that this version cannot read: its payload as text. */
  | { kind: "other"; label: string; text: StoredText };

/**
 * One row of a turn. `idx` is the index of its first stored row, and
 * `sources` are the stored rows that it shows: two rows with the same sources
 * look the same (`sameRow`).
 */
export type Row = RowContent & { idx: number; sources: TranscriptEvent[] };

/**
 * The marks of a cut text.
 *
 * - `\n[N more bytes]` after a tool result.
 * - `CUT_MARK` after a text or a value above a limit of the driver. In a list
 *   it is the last item, and in an object it is a key.
 * - `…` after a text that has the size of a limit.
 */
const BYTES_MARK = /\n\[(\d{1,15}) more bytes\]$/;
export const CUT_MARK = "…[cut: larger than the limit of the driver]";
const ELLIPSIS = "…";

/**
 * The limits of the drivers in UTF-8 bytes, for each kind of text. A text that
 * ends with `…` or with `[N more bytes]` is a cut text only when it has the
 * size of a limit of its kind: an agent can also write these characters. A
 * kind with no limit here (the text of the agent, an urgent message) keeps
 * each character.
 */
export const LIMITS = {
  /**
   * Tool results: 256 KiB (#490), and 4 KiB and 16 KiB in the rows of earlier
   * versions. When a driver gets a new limit for results, add it here. The
   * older limits stay, because the older rows stay in the store.
   */
  result: [4096, 16_384, 262_144],
  subagent: [16_384],
  error: [1024],
  plan: [1024],
  /** The texts of the calls and the results of `SMALL_TEXT_TOOLS`. */
  small: [1024],
} as const;

type Limits = readonly number[];
const NO_LIMITS: Limits = [];

/**
 * The tools whose input and result have only small texts: the driver cuts each
 * of them to 1 KiB (`OTHER_TEXT_MAX_BYTES`), for example the query of a web
 * search.
 */
const SMALL_TEXT_TOOLS: ReadonlySet<string> = new Set([
  "collabAgentToolCall",
  "dynamicToolCall",
  "functionCallOutput",
  "imageView",
  "subAgentActivity",
  "webSearch",
]);

/** The smallest text that can end with `CUT_MARK` (the limit of the driver is 8 KiB or more). */
const CUT_MARK_MIN = 8000;

/** The smallest payload of a tool call whose input can be cut (the limit is 1 MiB with the cost of each value). */
const CUT_INPUT_MIN = 64 * 1024;

function byteLength(text: string): number {
  return new TextEncoder().encode(text).length;
}

/**
 * Tells if `text` has the size of a cut at one of `limits`. A cut is at a
 * character boundary (at most 3 bytes before the limit), and the limit counts
 * the mark `…` (3 bytes) or not. `share` permits a smaller text, as a part of
 * the limit.
 */
function atLimit(text: string, limits: Limits, share = 0): boolean {
  // A character has one byte or more: a longer text is above each limit.
  if (text.length > Math.max(0, ...limits)) return false;
  const bytes = byteLength(text);
  return limits.some((limit) => bytes >= limit - Math.max(6, limit * share) && bytes <= limit);
}

/**
 * A text of the store, with no mark of a cut, and the size of the part that
 * is not in the store. `limits` are the limits of the kind of the text
 * (`LIMITS`). A text that only looks like a cut text keeps each of its
 * characters.
 */
export function storedText(text: string, limits: Limits = NO_LIMITS): StoredText {
  const bytes = BYTES_MARK.exec(text);
  if (bytes !== null) {
    const body = text.slice(0, bytes.index);
    // The supervisor can replace a member token after the cut of the driver,
    // which makes the text a little shorter.
    if (atLimit(body, limits, 1 / 32)) {
      return { text: body, missing: { bytes: Number(bytes[1]) } };
    }
  }
  if (text.endsWith(CUT_MARK) && text.length >= CUT_MARK_MIN) {
    return { text: text.slice(0, -CUT_MARK.length), missing: { bytes: null } };
  }
  if (text.endsWith(ELLIPSIS)) {
    const body = text.slice(0, -ELLIPSIS.length);
    if (atLimit(body, limits)) return { text: body, missing: { bytes: null } };
  }
  return { text, missing: null };
}

/** A text of a call or a result of `SMALL_TEXT_TOOLS`. */
function smallText(value: StoredText): StoredText {
  return value.missing === null ? storedText(value.text, LIMITS.small) : value;
}

/** The words about the part of a text that is not in the store. */
export function missingText(missing: Missing): string {
  if (missing.bytes === null) {
    return "The end of this text is missing. The app stored only the first part, and it did not store the size of the rest.";
  }
  const size =
    missing.bytes === 1 ? "1 byte is" : `${missing.bytes.toLocaleString("en-US")} bytes are`;
  return `The end of this text is missing: ${size} not stored. The app stored only the first part.`;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function parse(payload: string): Record<string, unknown> | null {
  try {
    const value: unknown = JSON.parse(payload);
    return isObject(value) ? value : null;
  } catch {
    return null;
  }
}

function stringField(value: Record<string, unknown>, key: string): string | null {
  const field = value[key];
  return typeof field === "string" ? field : null;
}

/** A JSON value as text: a string as it is, any other value as formatted JSON. */
function jsonText(value: unknown): string {
  if (typeof value === "string") return value;
  if (value === undefined) return "";
  try {
    return JSON.stringify(value, null, 2) ?? "";
  } catch {
    return String(value);
  }
}

/** The most fields that one input shows apart. An input with more shows as formatted JSON. */
export const MAX_FIELDS = 200;

/** The most levels of an input that show as fields. A deeper value shows as formatted JSON. */
export const MAX_DEPTH = 6;

function isPlainValue(value: unknown): boolean {
  return value === null || typeof value !== "object";
}

/** A list of short values with no line break: it shows as one line of JSON. */
function isShortList(list: readonly unknown[]): boolean {
  return list.every(
    (item) =>
      isPlainValue(item) &&
      (typeof item !== "string" || (item.length <= 200 && !/[\r\n]/.test(item))),
  );
}

/** Adds the fields of `value` with the path `name` to `fields`. `cut`: the driver can have cut the input. */
function addFields(
  fields: Field[],
  name: string | null,
  value: unknown,
  depth: number,
  cut: boolean,
): void {
  // The JSON of an input above the limit: the caller drops these fields.
  if (fields.length > MAX_FIELDS) return;
  if (typeof value === "string") {
    const text: StoredText =
      cut && value.endsWith(CUT_MARK)
        ? { text: value.slice(0, -CUT_MARK.length), missing: { bytes: null } }
        : { text: value, missing: null };
    fields.push({ name, value: text });
    return;
  }
  const child = (key: string) => (name === null ? key : `${name}.${key}`);
  if (isObject(value) && depth < MAX_DEPTH) {
    const entries = Object.entries(value);
    if (entries.length > 0) {
      for (const [key, item] of entries) {
        if (cut && key === CUT_MARK) {
          fields.push({ name, value: { text: "", missing: { bytes: null } } });
        } else {
          addFields(fields, child(key), item, depth + 1, cut);
        }
      }
      return;
    }
  }
  if (Array.isArray(value) && depth < MAX_DEPTH) {
    const lost = cut && value.at(-1) === CUT_MARK;
    const items: unknown[] = lost ? value.slice(0, -1) : value;
    if (isShortList(items)) {
      fields.push({
        name,
        value: { text: JSON.stringify(items), missing: lost ? { bytes: null } : null },
      });
      return;
    }
    items.forEach((item, index) => {
      addFields(fields, `${name ?? ""}[${index}]`, item, depth + 1, cut);
    });
    if (lost) fields.push({ name, value: { text: "", missing: { bytes: null } } });
    return;
  }
  if (value !== undefined) {
    fields.push({ name, value: { text: jsonText(value), missing: null } });
  }
}

/**
 * The input of a tool call as fields: each string with its real line breaks,
 * and each value in an object or a list with its path (`edits[0].new_string`).
 * `size` is the size of the payload.
 */
export function inputFields(input: unknown, size = 0): Field[] {
  const cut = size >= CUT_INPUT_MIN;
  const fields: Field[] = [];
  addFields(fields, null, input, 0, cut);
  if (fields.length > MAX_FIELDS) {
    const text = jsonText(input);
    const missing = cut && text.includes(CUT_MARK) ? { bytes: null } : null;
    return [{ name: null, value: { text, missing } }];
  }
  return fields;
}

const BY_TEXT: Record<PermissionBy, string> = {
  human: "by you",
  rule: "by an Always allow rule",
  app: "by the app",
};

/** The text of a `permission` row (docs/design-m3.md, section 7.5). */
export function permissionText(decision: string, by: string): string {
  const who = Object.hasOwn(BY_TEXT, by) ? BY_TEXT[by as PermissionBy] : "";
  const suffix = who.length > 0 ? ` ${who}` : "";
  switch (decision as ApprovalState) {
    case "open":
      return "asked for permission";
    case "allowed":
      return `allowed${suffix}`;
    case "denied":
      return `denied${suffix}`;
    case "closed":
      return "ended with no answer";
    default:
      return `decision: ${decision}`;
  }
}

const PLAN_MARKS: readonly PlanMark[] = ["pending", "in_progress", "completed"];

/** The status of a step as this version knows it. */
function planMark(status: unknown): PlanMark {
  return PLAN_MARKS.find((mark) => mark === status) ?? "other";
}

function planPiece(payload: Record<string, unknown>): Extract<RowContent, { kind: "plan" }> {
  const explanation = stringField(payload, "explanation");
  const raw = Array.isArray(payload.steps) ? payload.steps : [];
  return {
    kind: "plan",
    explanation:
      explanation === null || explanation.length === 0
        ? null
        : storedText(explanation, LIMITS.plan),
    steps: raw.map((item) => ({
      step: storedText(
        isObject(item) ? (stringField(item, "step") ?? "") : jsonText(item),
        LIMITS.plan,
      ),
      status: isObject(item) ? planMark(item.status) : "other",
    })),
  };
}

/** What one stored row says, before the rows of a tool call come together. */
type Piece = {
  content: RowContent;
  /** The ID of a tool call or of a tool result. */
  callId: string | null;
  /** The call ID of the subagent that wrote this text. */
  parent: string | null;
};

/** The stored rows never change, so each one is read one time. */
const pieces = new WeakMap<TranscriptEvent, Piece>();

function pieceOf(event: TranscriptEvent): Piece {
  let piece = pieces.get(event);
  if (piece === undefined) {
    piece = readPiece(event);
    pieces.set(event, piece);
  }
  return piece;
}

function readPiece(event: TranscriptEvent): Piece {
  const only = (content: RowContent): Piece => ({ content, callId: null, parent: null });
  const payload = parse(event.payload);
  const other = (): Piece =>
    only({ kind: "other", label: String(event.kind), text: storedText(event.payload) });
  if (payload === null) return other();
  switch (event.kind) {
    case "text": {
      const parent = stringField(payload, "parent");
      const text = storedText(
        stringField(payload, "text") ?? "",
        parent === null ? NO_LIMITS : LIMITS.subagent,
      );
      return parent === null
        ? only({ kind: "text", text })
        : { content: { kind: "subagent", parent, text }, callId: null, parent };
    }
    case "thinking":
      return only({ kind: "thinking", text: storedText(stringField(payload, "text") ?? "") });
    case "plan":
      return only(planPiece(payload));
    case "tool_call": {
      const name = stringField(payload, "name") ?? "unknown tool";
      const input = inputFields(payload.input, event.payload.length);
      return {
        content: {
          kind: "tool",
          name,
          bus: name.startsWith(BUS_PREFIX),
          input: SMALL_TEXT_TOOLS.has(name)
            ? input.map((field) => ({ ...field, value: smallText(field.value) }))
            : input,
          result: null,
          subagent: [],
        },
        callId: stringField(payload, "id"),
        parent: null,
      };
    }
    case "tool_result": {
      const ok = typeof payload.ok === "boolean" ? payload.ok : null;
      const text = jsonText(payload.summary);
      const cut = event.cutBytes ?? null;
      const result: ToolResult =
        cut === null
          ? { ok, output: storedText(text, LIMITS.result), rest: null }
          : {
              ok,
              output: { text: text.replace(BYTES_MARK, ""), missing: null },
              rest: { idx: event.idx, bytes: cut },
            };
      return {
        content: { kind: "result", result },
        callId: stringField(payload, "id"),
        parent: null,
      };
    }
    case "permission": {
      const tool = stringField(payload, "tool") ?? "unknown tool";
      return only({
        kind: "permission",
        tool,
        bus: tool.startsWith(BUS_PREFIX),
        text: permissionText(
          stringField(payload, "decision") ?? "",
          stringField(payload, "by") ?? "",
        ),
      });
    }
    case "steered":
      return only({ kind: "steered", text: storedText(stringField(payload, "text") ?? "") });
    case "error":
      return only({
        kind: "error",
        text: storedText(stringField(payload, "message") ?? jsonText(payload), LIMITS.error),
      });
    default:
      return other();
  }
}

/** The kinds of the texts that the agent writes in parts, and that show live. */
export type PartKind = "text" | "thinking";

/**
 * The part of the agent that a row holds, or `null` for each other row. The
 * text of a subagent (a `text` row with `parent`) is not a part of the agent:
 * the live tails ignore it.
 */
export function partOf(event: TranscriptEvent): { kind: PartKind; text: string } | null {
  const { content } = pieceOf(event);
  return content.kind === "text" || content.kind === "thinking"
    ? { kind: content.kind, text: content.text.text }
    : null;
}

/** #490: the result in a whole row (`read_turn_row`), or `null` for another row. The caller keeps it. */
export function resultOf(event: TranscriptEvent): ToolResult | null {
  const { content } = readPiece(event);
  return content.kind === "result" ? content.result : null;
}

/** One piece of a thinking summary: a title, or the text between two titles. */
export type ThinkingPiece = { title: boolean; text: string };

/** A line that is only a bold text: the form of the titles of a summary. */
const TITLE_LINE = /^([ \t]*)\*\*([^*\s](?:[^*]*[^*\s])?)\*\*([ \t]*)$/;

/** A title whose end did not come yet. */
const OPEN_TITLE_LINE = /^([ \t]*)\*\*([^*]*)\*?$/;

/**
 * The pieces of a thinking summary, in order. A line `**Title**` is a title,
 * with no asterisks. Each other character stays as it is: also a space, a line
 * break, and an asterisk in a line with other text. Only the line breaks at the
 * end of the summary go away. `live`: the model writes the text now, so the
 * last line can be the start of a title.
 */
export function thinkingPieces(text: string, live = false): ThinkingPiece[] {
  const pieces: ThinkingPiece[] = [];
  const lines = text.replace(/[\r\n]+$/, "").split("\n");
  lines.forEach((line, index) => {
    const isOpen = live && index === lines.length - 1;
    const title = TITLE_LINE.exec(line) ?? (isOpen ? OPEN_TITLE_LINE.exec(line) : null);
    const shown = title === null ? line : `${title[1]}${title[2]}${title[3] ?? ""}`;
    const end = index < lines.length - 1 ? "\n" : "";
    const last = pieces.at(-1);
    if (title === null && last !== undefined && !last.title) last.text += line + end;
    else pieces.push({ title: title !== null, text: shown + end });
  });
  return pieces;
}

/** The rows of a list of stored rows. The list of a turn is never changed, so it is read one time. */
const rowLists = new WeakMap<readonly TranscriptEvent[], Row[]>();

/**
 * The rows of a turn, in `idx` order. A `tool_result` goes into the row of
 * the `tool_call` with the same `id`; a result with no such call is a row
 * of its own. The text of a subagent goes into the row of its tool call (a
 * row of its own when the call is not in the turn).
 */
export function rowsOf(events: readonly TranscriptEvent[]): Row[] {
  let rows = rowLists.get(events);
  if (rows === undefined) {
    rows = readRows(events);
    rowLists.set(events, rows);
  }
  return rows;
}

function readRows(events: readonly TranscriptEvent[]): Row[] {
  const rows: Row[] = [];
  const calls = new Map<string, Extract<Row, { kind: "tool" }>>();
  for (const event of [...events].sort((a, b) => a.idx - b.idx)) {
    const { content, callId, parent } = pieceOf(event);
    const call = calls.get(parent ?? callId ?? "");
    if (content.kind === "result" && call !== undefined && call.result === null) {
      call.result = SMALL_TEXT_TOOLS.has(call.name)
        ? { ...content.result, output: smallText(content.result.output) }
        : content.result;
      call.sources.push(event);
      continue;
    }
    if (content.kind === "subagent" && call !== undefined) {
      call.subagent.push({ idx: event.idx, text: content.text });
      call.sources.push(event);
      continue;
    }
    if (content.kind === "tool") {
      // The piece stays as it is: the row gets its own list of texts.
      const row = { ...content, subagent: [], idx: event.idx, sources: [event] };
      if (callId !== null) calls.set(callId, row);
      rows.push(row);
      continue;
    }
    rows.push({ ...content, idx: event.idx, sources: [event] });
  }
  return rows;
}

/** Tells if two rows show the same stored rows. */
export function sameRow(a: Row, b: Row): boolean {
  return (
    a === b ||
    (a.idx === b.idx &&
      a.sources.length === b.sources.length &&
      a.sources.every((event, index) => event === b.sources[index]))
  );
}

/**
 * The size of a row for the window of the shown rows (`historyWindow.ts`), in
 * characters. It counts the rest of a long result before the view reads it, so
 * that a load does not change the window.
 */
export function rowWeight(row: Row): number {
  return row.sources.reduce((sum, event) => sum + event.payload.length + (event.cutBytes ?? 0), 0);
}

const TRIGGER_LABELS: Record<TurnTrigger, string> = {
  start: "First turn",
  delivery: "Delivery",
  compact: "Compaction",
  handoff: "Handoff note",
  human: "Human",
  cli: "Turn of the CLI",
};

const STATE_LABELS: Record<TurnState, string> = {
  running: "Running",
  completed: "Completed",
  interrupted: "Stopped",
  failed: "Failed",
};

export function triggerLabel(trigger: TurnTrigger): string {
  return Object.hasOwn(TRIGGER_LABELS, trigger) ? TRIGGER_LABELS[trigger] : String(trigger);
}

export function turnStateLabel(state: TurnState): string {
  return Object.hasOwn(STATE_LABELS, state) ? STATE_LABELS[state] : String(state);
}

/** The usage of a turn: "context 41k, in 1.2k, out 300 tokens", or `null`. */
export function usageText(turn: TranscriptTurn): string | null {
  const parts: string[] = [];
  if (turn.contextTokens !== null) {
    parts.push(`context ${tokensText(turn.contextTokens)}`);
  }
  if (turn.inputTokens !== null) {
    parts.push(`in ${tokensText(turn.inputTokens)}`);
  }
  if (turn.outputTokens !== null) {
    parts.push(`out ${tokensText(turn.outputTokens)}`);
  }
  return parts.length === 0 ? null : `${parts.join(", ")} tokens`;
}
