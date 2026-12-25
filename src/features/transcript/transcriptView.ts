// The rows of the transcript drawer (PRD 11.5; docs/design-m3.md, sections
// 3.5, 7.5 and 13.4). Pure functions: no React and no DOM.
//
// Each payload is JSON text from the store, and most of its text comes from
// an agent or a tool: it can be long, hold markup, or hold characters that
// hide other characters. The drawer shows it only as text (never as markup),
// cut to a limit, through `boxText` of the approvals tray, so that a hidden
// character shows as `[U+XXXX]`.

import type { ApprovalState } from "../../bindings/ApprovalState";
import type { PermissionBy } from "../../bindings/PermissionBy";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import type { TurnState } from "../../bindings/TurnState";
import type { TurnTrigger } from "../../bindings/TurnTrigger";
import { visibleText } from "../approvals/inputView";
import { tokensText } from "../members/contextText";

/** The most characters of the turn input that the drawer shows. */
export const INPUT_LIMIT = 20_000;
/** The most characters of one text row. */
export const TEXT_LIMIT = 20_000;
/** The most characters of the input of a tool call, as JSON. */
export const TOOL_INPUT_LIMIT = 10_000;
/**
 * The most characters of the result of a tool call. #459, issue 5 (a): the
 * drivers store 16 KiB of a result, so the full stored result shows. The
 * 64 more characters keep the cut mark of a driver: the Codex driver adds
 * `\n[N more bytes]` after its 16 384 bytes (review P3-3 of PR #475).
 */
export const RESULT_LIMIT = 16_384 + 64;
/** #459, issue 5 (b): the most characters of the explanation and of one step of a plan. */
export const PLAN_TEXT_LIMIT = 1_024;
/** The most steps of a plan that show (the drivers keep at most 50). */
export const PLAN_STEP_LIMIT = 50;
/** The most characters of an error, a tool name or an unknown row. */
export const SHORT_LIMIT = 1_000;
/** The most characters of the live text of the running turn. The newest stay. */
export const LIVE_LIMIT = 2_000;
/** The most turns in the DOM. The cache can hold more after many Load older. */
export const MAX_SHOWN_TURNS = 150;
/** The count of turns that "Show older turns" and "Show newer turns" move the window. */
export const TURN_STEP = 50;

/**
 * The window of the shown turns: the index of the first one, and the count
 * of loaded turns before and after it. `start` `null` follows the newest
 * turns. A start out of range stops at the nearest end.
 */
export function turnWindow(
  total: number,
  start: number | null,
): { start: number; olderHidden: number; newerHidden: number } {
  const last = Math.max(0, total - MAX_SHOWN_TURNS);
  const first = start === null ? last : Math.min(Math.max(0, start), last);
  return {
    start: first,
    olderHidden: first,
    newerHidden: Math.max(0, total - first - MAX_SHOWN_TURNS),
  };
}

/** The rows of a turn that show at first, and the rows that "Show more rows" adds. */
export const ROW_STEP = 100;

/** The prefix of the bus tools (`mcp__room__send`, PRD 9). */
export const BUS_PREFIX = "mcp__room__";

/** A text cut to a limit: `cut` is the count of characters that do not show. */
export type Clip = { text: string; cut: number };

/** Tells if the code unit at `index` is the first half of a surrogate pair. */
function highSurrogate(text: string, index: number): boolean {
  const code = text.charCodeAt(index);
  return code >= 0xd800 && code <= 0xdbff;
}

/**
 * The first `limit` code units of a text. The cut never splits a
 * surrogate pair.
 */
export function clip(text: string, limit: number): Clip {
  if (text.length <= limit) {
    return { text, cut: 0 };
  }
  const end = limit > 0 && highSurrogate(text, limit - 1) ? limit - 1 : limit;
  return { text: text.slice(0, end), cut: text.length - end };
}

/** The last `limit` code units of a text. The cut never splits a surrogate pair. */
export function clipEnd(text: string, limit: number): Clip {
  if (text.length <= limit) {
    return { text, cut: 0 };
  }
  let start = text.length - limit;
  if (start > 0 && highSurrogate(text, start - 1)) {
    start += 1;
  }
  return { text: text.slice(start), cut: start };
}

/** The result of a tool call. `ok` is `null` when the payload does not say. */
export type ToolResult = { ok: boolean | null; summary: Clip };

/** #459, issue 5 (b): the status of a step of a plan. `other` for a status that this version does not know. */
export type PlanMark = "pending" | "in_progress" | "completed" | "other";

/** One step of a plan: its text as it shows, and its status. */
export type PlanItem = { step: Clip; status: PlanMark };

/** #459, issue 5 (c): the text of a subagent. */
export type SubagentClip = { idx: number; text: Clip };

/** One row of a turn. */
export type Row =
  | { kind: "text"; idx: number; text: Clip }
  | {
      kind: "tool";
      idx: number;
      name: string;
      /** A bus tool (`mcp__room__*`): the drawer styles it apart. */
      bus: boolean;
      /**
       * #459: one line about the input (`toolSummary`), for the line
       * `● <name>(<summary>)` of the agent window.
       */
      summary: string;
      input: Clip;
      /** The result with the same call ID, or `null`. */
      result: ToolResult | null;
      /**
       * #459, issue 5 (c): the text rows of the subagent of this call (the
       * rows with `parent` = the call ID), in order.
       */
      subagent: SubagentClip[];
    }
  /** A result with no call before it in the turn. */
  | { kind: "result"; idx: number; result: ToolResult }
  | { kind: "permission"; idx: number; tool: string; bus: boolean; text: string }
  | { kind: "error"; idx: number; text: Clip }
  /**
   * M4 (docs/design-m4.md, section 7.7): an urgent message that the CLI took
   * into the turn. The text is the stored input with no marker. The row
   * comes at the end of the turn that took it, not at the time of the steer.
   */
  | { kind: "steered"; idx: number; text: Clip }
  /**
   * #459, issue 5 (b): a plan of the agent. Each update is the whole plan.
   * `latest` is true for the last plan of the turn: the window shows it as a
   * list, and folds the earlier ones.
   */
  | {
      kind: "plan";
      idx: number;
      explanation: Clip | null;
      steps: PlanItem[];
      /** The count of steps that do not show. */
      stepsCut: number;
      latest: boolean;
    }
  /** #459, issue 5 (c): the text of a subagent whose tool call is not in the turn. */
  | { kind: "subagent"; idx: number; parent: string; text: Clip }
  /** A row that this version cannot read: its payload as text. */
  | { kind: "other"; idx: number; label: string; text: Clip };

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

/**
 * #459, issue 5 (c): tells if a row is the text of a subagent (a `text` row
 * with `parent`). It is not the text of the agent, and the live tail of the
 * agent window ignores it.
 */
export function isSubagentText(event: TranscriptEvent): boolean {
  if (event.kind !== "text") return false;
  const payload = parse(event.payload);
  return payload !== null && stringField(payload, "parent") !== null;
}

/** A JSON value as text: a string as it is, any other value formatted. */
function jsonText(value: unknown): string {
  if (typeof value === "string") {
    return value;
  }
  if (value === undefined) {
    return "";
  }
  try {
    return JSON.stringify(value, null, 2) ?? "";
  } catch {
    return String(value);
  }
}

/** The most characters of a tool name or a label. */
export const NAME_LIMIT = 120;

/**
 * A tool name or a label as the drawer shows it: cut to `NAME_LIMIT`, and
 * each hidden character as `[U+XXXX]` (`visibleText` of the tray), so that
 * a name cannot hide a part of itself.
 */
export function toolName(name: string): string {
  const cut = clip(name, NAME_LIMIT);
  return visibleText(cut.cut > 0 ? `${cut.text}…` : cut.text);
}

/**
 * #459 (docs/design-agent-view.md, section 4.3): the input fields that name
 * what a tool call works on, in the order in which the summary looks for
 * them. They are names of input fields, not of a provider or a tool.
 */
export const SUMMARY_FIELDS = ["command", "file_path", "path", "pattern", "url", "query"] as const;

/** The most characters of the summary of a tool call. */
export const SUMMARY_LIMIT = 120;

/**
 * The summary of the input of a tool call (section 4.3): the first of
 * `SUMMARY_FIELDS` that is a string, else the first string field, cut to one
 * line of `SUMMARY_LIMIT` characters, with each hidden character as
 * `[U+XXXX]`. An input with no string field gives an empty summary.
 */
export function toolSummary(input: unknown): string {
  if (!isObject(input)) {
    return "";
  }
  const named = SUMMARY_FIELDS.map((key) => input[key]).find((value) => typeof value === "string");
  const first = named ?? Object.values(input).find((value) => typeof value === "string");
  if (typeof first !== "string") {
    return "";
  }
  const lines = first.trim().split(/\r\n|\r|\n/);
  const line = lines[0] ?? "";
  const cut = clip(line, SUMMARY_LIMIT);
  const more = cut.cut > 0 || lines.length > 1;
  return visibleText(more ? `${cut.text}…` : cut.text);
}

/** The count of lines of a tool result that show under its call (section 4.3). */
export const RESULT_HEAD_LINES = 5;

/** The most characters of the first lines of a tool result: one long line also folds. */
export const RESULT_HEAD_CHARS = 600;

/**
 * The first `count` lines of a text, at most `chars` UTF-16 units (a
 * surrogate pair is not cut), the count of the other lines (`more`), and
 * the count of the units that do not show (`rest`, 0 when the head is the
 * full text). A last line break does not count as a line.
 */
export function headLines(
  text: string,
  count: number,
  chars: number = RESULT_HEAD_CHARS,
): { head: string; more: number; rest: number } {
  const lines = text.replace(/\n$/, "").split("\n");
  let head = lines.length <= count ? text : lines.slice(0, count).join("\n");
  const more = Math.max(0, lines.length - count);
  if (head.length > chars) {
    let end = chars;
    const code = head.charCodeAt(end - 1);
    if (code >= 0xd800 && code <= 0xdbff) end -= 1;
    head = head.slice(0, end);
  }
  return { head, more, rest: head === text ? 0 : text.length - head.length };
}

const BY_TEXT: Record<PermissionBy, string> = {
  human: "by you",
  rule: "by an Always allow rule",
  app: "by the app",
};

/** The text of a `permission` row (section 7.5). */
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
      return `decision: ${clip(decision, 40).text}`;
  }
}

const PLAN_MARKS: readonly PlanMark[] = ["pending", "in_progress", "completed"];

/** The status of a step as this version knows it. */
function planMark(status: unknown): PlanMark {
  return PLAN_MARKS.find((mark) => mark === status) ?? "other";
}

/** The plan row of a `plan` payload (issue 5 (b)). `latest` is set after all rows are read. */
function planRow(idx: number, payload: Record<string, unknown>): Extract<Row, { kind: "plan" }> {
  const explanation = stringField(payload, "explanation");
  const raw = Array.isArray(payload.steps) ? payload.steps : [];
  const steps: PlanItem[] = raw.slice(0, PLAN_STEP_LIMIT).map((item) => {
    const step = isObject(item) ? (stringField(item, "step") ?? "") : jsonText(item);
    return {
      step: clip(step, PLAN_TEXT_LIMIT),
      status: isObject(item) ? planMark(item.status) : "other",
    };
  });
  return {
    kind: "plan",
    idx,
    explanation: explanation === null ? null : clip(explanation, PLAN_TEXT_LIMIT),
    steps,
    stepsCut: raw.length - steps.length,
    latest: false,
  };
}

/**
 * The rows of a turn, in `idx` order. A `tool_result` goes into the row of
 * the `tool_call` with the same `id`; a result with no such call is a row
 * of its own. #459, issue 5: the text of a subagent goes into the row of its
 * tool call (a row of its own when the call is not in the turn), and the last
 * plan of the turn is `latest`.
 */
export function rowsOf(events: readonly TranscriptEvent[]): Row[] {
  const rows: Row[] = [];
  const calls = new Map<string, Extract<Row, { kind: "tool" }>>();
  const sorted = [...events].sort((a, b) => a.idx - b.idx);
  for (const event of sorted) {
    const payload = parse(event.payload);
    const idx = event.idx;
    if (payload === null) {
      rows.push({
        kind: "other",
        idx,
        label: toolName(String(event.kind)),
        text: clip(event.payload, SHORT_LIMIT),
      });
      continue;
    }
    switch (event.kind) {
      case "text": {
        const text = clip(stringField(payload, "text") ?? "", TEXT_LIMIT);
        const parent = stringField(payload, "parent");
        if (parent === null) {
          rows.push({ kind: "text", idx, text });
          break;
        }
        const call = calls.get(parent);
        if (call !== undefined) {
          call.subagent.push({ idx, text });
        } else {
          rows.push({ kind: "subagent", idx, parent: toolName(parent), text });
        }
        break;
      }
      case "plan":
        rows.push(planRow(idx, payload));
        break;
      case "tool_call": {
        const name = stringField(payload, "name") ?? "unknown tool";
        const row: Extract<Row, { kind: "tool" }> = {
          kind: "tool",
          idx,
          name: toolName(name),
          bus: name.startsWith(BUS_PREFIX),
          summary: toolSummary(payload.input),
          input: clip(jsonText(payload.input), TOOL_INPUT_LIMIT),
          result: null,
          subagent: [],
        };
        const id = stringField(payload, "id");
        if (id !== null) {
          calls.set(id, row);
        }
        rows.push(row);
        break;
      }
      case "tool_result": {
        const ok = typeof payload.ok === "boolean" ? payload.ok : null;
        const result: ToolResult = {
          ok,
          summary: clip(jsonText(payload.summary), RESULT_LIMIT),
        };
        const id = stringField(payload, "id");
        const call = id === null ? undefined : calls.get(id);
        if (call !== undefined && call.result === null) {
          call.result = result;
        } else {
          rows.push({ kind: "result", idx, result });
        }
        break;
      }
      case "permission": {
        const tool = stringField(payload, "tool") ?? "unknown tool";
        rows.push({
          kind: "permission",
          idx,
          tool: toolName(tool),
          bus: tool.startsWith(BUS_PREFIX),
          text: permissionText(
            stringField(payload, "decision") ?? "",
            stringField(payload, "by") ?? "",
          ),
        });
        break;
      }
      case "steered":
        rows.push({
          kind: "steered",
          idx,
          text: clip(stringField(payload, "text") ?? "", INPUT_LIMIT),
        });
        break;
      case "error":
        rows.push({
          kind: "error",
          idx,
          text: clip(stringField(payload, "message") ?? jsonText(payload), SHORT_LIMIT),
        });
        break;
      default:
        rows.push({
          kind: "other",
          idx,
          label: toolName(String(event.kind)),
          text: clip(event.payload, SHORT_LIMIT),
        });
    }
  }
  for (let index = rows.length - 1; index >= 0; index -= 1) {
    const row = rows[index];
    if (row?.kind === "plan") {
      row.latest = true;
      break;
    }
  }
  return rows;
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
  return Object.hasOwn(TRIGGER_LABELS, trigger) ? TRIGGER_LABELS[trigger] : clip(trigger, 40).text;
}

export function turnStateLabel(state: TurnState): string {
  return Object.hasOwn(STATE_LABELS, state) ? STATE_LABELS[state] : clip(state, 40).text;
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
