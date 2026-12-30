// The state of the history of one agent (docs/design-agent-view.md, sections
// 3.3 and 4.2). It is not in the store of the app (`src/state/`): it exists
// only while the view "Agents" shows that agent. The UI holds no source of
// truth: each turn and each row comes from the store of the core
// (`read_transcript`, `read_turn`); the live tail is the text of the
// `member://activity` events that the view did not read as a row yet.
//
// The live tails and the stored rows. The agent writes its text and its
// thinking summary (#490) in parts. The supervisor writes the row of a part
// (`flush_text`) only before a row or a text of another kind, or at the end of
// the turn. Then it sends the last joined text of that part, then the activity
// of the other kind. So the thinking ends the text before it, and the text ends
// the thinking before it. Thus:
//
// - An activity of another kind seals the open tail: its row is in the store.
//   The next text starts a new tail. The sealed tail shows until a read gives
//   its row. A list is necessary: the thinking can start before the read of the
//   text before it ends.
// - A sealed tail clears when a read gives a new row with its text, or at the
//   end of each read of its turn that started after the seal. The second rule
//   also clears a tail with a gap (a lost activity).
// - The open tail clears when a read gives its row: a new row of its kind that
//   holds its text, or that is the last row of the turn, with no activity of
//   another kind during the read. Then each activity of that kind and that
//   turn is dropped until the next activity of another kind (`storedPart`). So
//   the late last text of the part does not start a tail that repeats the row.
// - A read that gives a new row before other rows (an older part) does not
//   clear an open tail: the tail is the text of a later part.
// - A summary with no visible character has no row. Its tail clears at the seal.
// - An activity with `whole` (#493) has the text of the open part from its
//   start: it takes the place of the open tail. The core sends it when the view
//   asks (`controller.ts`), in the order of the other activities: the text
//   before it is in it, and the text after it is not. The view drops it when a
//   read gave the row of that part first.
// - A `text` row with `parent` is the text of a subagent (#459, issue 5
//   (c)). It has no activity and is not in a tail, so these rules ignore
//   it. The supervisor writes a `plan` row with the activity `plan`, which
//   seals the tail as each other kind does (review of PR #475, P2-1).
// - The tails together hold at most `LIVE_LIMIT` characters. Above it, the
//   oldest live text leaves the view, and `skipped` counts it, so that the view
//   says it in words. The stored row shows the whole text.
// - #515: an activity with `lost` stands for activities that the core dropped
//   (a full lane). It has the kind and the turn of the last one, and no text.
//   The tail where the text is missing gets `gap`, so that the view says it in
//   words: the open tail of its kind, else a new empty tail of its kind (and
//   the open tail of the other kind that this seals); for another kind, the
//   last tail of the turn. The controller asks for the open
//   part again, and the `whole` activity takes the place of the tail and of
//   its gap. A tail that a read clears takes its gap with it.
//
// #459, issue 5 (d): the marks. The view keeps the room events of its
// member that change its session or its turn (`MARK_KINDS`) and shows each
// one as a line between the turns (`placeMarks`). An event can come again
// with new facts (the hub writes `afterTokens` of a compaction later into
// the same event): the newer one replaces the older one by `id`.
//
// Pure functions: no React, no DOM and no call of the core.

import type { ActivityEvent } from "../../bindings/ActivityEvent";
import type { AgentHeader } from "../../bindings/AgentHeader";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomEventView } from "../../bindings/RoomEventView";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import type { CoreError } from "../../core/errors";
import { clockTime } from "../members/memberText";
import { eventParts, type Part } from "../timeline/describe";
import { type PartKind, partOf } from "./turnRows";

export type HistoryState = {
  memberId: string;
  header: AgentHeader | null;
  /** Oldest first, no duplicate `id`. */
  turns: TranscriptTurn[];
  fromStart: boolean;
  /** The parts of the running turn whose rows the view does not have yet, oldest first. Only the last one can be open. */
  liveTails: readonly LiveTail[];
  /**
   * The count of the ends of a part: each activity of the member that is not
   * `text` or `thinking`, and each change between these two. A read takes it
   * at its start: when it changed, a part ended during the read.
   */
  activitySeq: number;
  /** The part whose last activities are in a stored row: they are dropped. */
  storedPart: { turnId: string; kind: PartKind } | null;
  /** `true`: new rows keep the newest row in view. */
  follow: boolean;
  /** The rows that came while `follow` was false. */
  unseen: number;
  readError: CoreError | null;
  /** #459, issue 5 (d): the room events of the member that show as marks, by `id`, oldest first. */
  marks: RoomEventView[];
};

/** #459, issue 5 (d): the kinds of the room events that show as marks in the view. */
export const MARK_KINDS: ReadonlySet<RoomEventView["kind"]["type"]> = new Set([
  "compacted",
  "compaction_failed",
  "restarted",
  "restart_failed",
  "moderator_control",
]);

/** Tells if a room event is a mark of the member `memberId`. */
export function isMark(event: RoomEventView, memberId: string): boolean {
  const kind = event.kind;
  switch (kind.type) {
    case "compacted":
    case "compaction_failed":
    case "restarted":
    case "restart_failed":
    case "moderator_control":
      return MARK_KINDS.has(kind.type) && kind.member === memberId;
    default:
      return false;
  }
}

/**
 * The place of each mark (section 12, issue 5 (d)): after the last turn that
 * started at or before the time of the mark. `after` maps a turn ID to its
 * marks. `before` holds the marks before the first turn: they show only when
 * `fromStart` (the list starts with the first turn of the member), else they
 * belong to turns that are not loaded, and `before` is empty.
 */
export function placeMarks(
  turns: readonly TranscriptTurn[],
  marks: readonly RoomEventView[],
  fromStart: boolean,
): { before: RoomEventView[]; after: Map<string, RoomEventView[]> } {
  const before: RoomEventView[] = [];
  const after = new Map<string, RoomEventView[]>();
  const sorted = [...marks].sort((a, b) => a.createdAt - b.createdAt || a.id - b.id);
  for (const mark of sorted) {
    let owner: TranscriptTurn | undefined;
    for (const turn of turns) {
      if (turn.startedAt <= mark.createdAt) owner = turn;
      else break;
    }
    if (owner === undefined) {
      if (fromStart || turns.length === 0) before.push(mark);
      continue;
    }
    const list = after.get(owner.id);
    if (list === undefined) after.set(owner.id, [mark]);
    else list.push(mark);
  }
  return { before, after };
}

/** The text for the moderator in a mark: the view knows only its own member. */
export const MODERATOR_TEXT = "The moderator";

/**
 * The text of a mark: the timeline text of the event (`eventParts`), with
 * the member of the view as the only known member. A control of the
 * moderator starts with "The moderator".
 */
export function markParts(mark: RoomEventView, member: MemberView): Part[] {
  const members = { [member.id]: member };
  const parts = eventParts(mark.kind, members, (at) => clockTime(at));
  return mark.kind.type === "moderator_control" ? [MODERATOR_TEXT, ...parts.slice(1)] : parts;
}

/** The look of a mark: a failure, a control of the moderator, or a plain mark. */
export function markLook(mark: RoomEventView): "failed" | "moderator" | "plain" {
  switch (mark.kind.type) {
    case "compaction_failed":
    case "restart_failed":
      return "failed";
    case "moderator_control":
      return "moderator";
    default:
      return "plain";
  }
}

/** Tells if two room events are equal. */
function sameMark(a: RoomEventView, b: RoomEventView): boolean {
  return (
    a.id === b.id &&
    a.createdAt === b.createdAt &&
    JSON.stringify(a.kind) === JSON.stringify(b.kind)
  );
}

/**
 * Tells if `event` is an older form of the compaction `old`: the hub writes
 * `afterTokens` later into the same event, never back to `null`. So a read
 * that started before that change cannot take it away.
 */
function olderCompaction(old: RoomEventView, event: RoomEventView): boolean {
  return (
    old.kind.type === "compacted" &&
    event.kind.type === "compacted" &&
    old.kind.afterTokens !== null &&
    event.kind.afterTokens === null
  );
}

/** The marks of `incoming` merged into `list` by `id`: the incoming one wins. The same array when nothing changes. */
function mergeMarks(
  list: RoomEventView[],
  incoming: readonly RoomEventView[],
  memberId: string,
): RoomEventView[] {
  const byId = new Map(list.map((mark) => [mark.id, mark]));
  let changed = false;
  for (const event of incoming) {
    if (!isMark(event, memberId)) continue;
    const old = byId.get(event.id);
    if (old !== undefined && (sameMark(old, event) || olderCompaction(old, event))) continue;
    byId.set(event.id, event);
    changed = true;
  }
  return changed ? [...byId.values()].sort((a, b) => a.id - b.id) : list;
}

/** One part of the text or of the thinking summary of a running turn. */
export type LiveTail = {
  turnId: string;
  kind: PartKind;
  text: string;
  /** `activitySeq` when the part ended: its row is in the store. `null`: the agent writes it now. */
  sealedAt: number | null;
  /** The count of the first characters that left the view (`LIVE_LIMIT`). */
  skipped: number;
  /** #515: activities of this part were lost: text can be missing in it. */
  gap: boolean;
};

const NO_TAILS: readonly LiveTail[] = [];

/** The most characters of the live tails together. */
export const LIVE_LIMIT = 256 * 1024;

/** The characters that leave in one step above `LIVE_LIMIT`, so that the text does not move at each activity. */
export const LIVE_STEP = 64 * 1024;

/** The tails with at most `LIVE_LIMIT` characters: the oldest text leaves first. */
function boundTails(tails: readonly LiveTail[]): readonly LiveTail[] {
  let extra = tails.reduce((sum, tail) => sum + tail.text.length, 0) - LIVE_LIMIT;
  if (extra <= 0) return tails;
  extra += LIVE_STEP;
  return tails.map((tail) => {
    let count = Math.min(extra, tail.text.length);
    extra -= count;
    // Not between the two halves of a character.
    if (/^[\uDC00-\uDFFF]/.test(tail.text.slice(count, count + 1))) count += 1;
    return count === 0
      ? tail
      : { ...tail, text: tail.text.slice(count), skipped: tail.skipped + count };
  });
}

/** The tails after the end of the open part of `turnId` (each turn when `null`). */
function sealTails(
  tails: readonly LiveTail[],
  turnId: string | null,
  seq: number,
): readonly LiveTail[] {
  const open = tails.at(-1);
  if (open === undefined || open.sealedAt !== null) return tails;
  if (turnId !== null && open.turnId !== turnId) return tails;
  const before = tails.slice(0, -1);
  // The supervisor writes no row for a summary with no visible character.
  if (open.kind === "thinking" && open.skipped === 0 && !/\S/.test(open.text)) return before;
  return [...before, { ...open, sealedAt: seq }];
}

/** The count of newest turns that a follow read takes (section 4.2). */
export const FOLLOW_PAGE = 5;

/** The most turns of one `read_transcript` call (`TRANSCRIPT_PAGE_LIMIT` of the core). */
export const PAGE_LIMIT = 50;

export function initialHistoryState(memberId: string): HistoryState {
  return {
    memberId,
    header: null,
    turns: [],
    fromStart: false,
    liveTails: NO_TAILS,
    activitySeq: 0,
    storedPart: null,
    follow: true,
    unseen: 0,
    readError: null,
    marks: [],
  };
}

export type HistoryAction =
  /** The answer of `get_agent`. */
  | { type: "header"; header: AgentHeader }
  /** `member://changed` of the member. */
  | { type: "member"; member: MemberView }
  /**
   * A page of the newest turns. `replace`: the page is the new list (the
   * first read, or a follow read that does not join the turns that the
   * view has). Else the page is merged by turn ID.
   */
  | {
      type: "page";
      turns: TranscriptTurn[];
      fromStart: boolean;
      replace: boolean;
      /** `activitySeq` at the start of the read. */
      seq: number;
    }
  /** The page before the turn `before` ("Load older turns"). */
  | { type: "older"; turns: TranscriptTurn[]; before: string; fromStart: boolean }
  /** The answer of `read_turn`: the turn with its rows after the last known row. */
  | { type: "turn"; turn: TranscriptTurn; seq: number }
  /** `member://activity` of the member. */
  | { type: "activity"; activity: ActivityEvent }
  | { type: "follow"; follow: boolean }
  /** #459, issue 5 (d): room events from `read_room_events` or `room://event`. */
  | { type: "marks"; events: readonly RoomEventView[] }
  | { type: "readError"; error: CoreError | null };

/** The index of the last row of a turn, or `null` for a turn with no row. */
export function lastIdx(turn: TranscriptTurn): number | null {
  let last: number | null = null;
  for (const event of turn.events) {
    if (last === null || event.idx > last) last = event.idx;
  }
  return last;
}

/**
 * Tells if a page of the newest turns joins the list `turns` with no gap:
 * the page has fewer turns than asked for (so it holds each turn of the
 * member), or the oldest turn of the page is in the list. A full page does
 * not join an empty list: older turns can exist before it.
 */
export function joins(
  turns: readonly TranscriptTurn[],
  page: readonly TranscriptTurn[],
  limit: number,
): boolean {
  if (page.length < limit) {
    return true;
  }
  const oldest = page[0];
  return oldest === undefined || turns.some((turn) => turn.id === oldest.id);
}

/** Tells if two rows are equal. */
function sameEvent(a: TranscriptEvent, b: TranscriptEvent): boolean {
  return a.idx === b.idx && a.kind === b.kind && a.payload === b.payload;
}

/** Tells if two turns are equal: each value and each row. */
export function sameTurn(a: TranscriptTurn, b: TranscriptTurn): boolean {
  return (
    a.id === b.id &&
    a.trigger === b.trigger &&
    a.state === b.state &&
    a.input === b.input &&
    a.contextTokens === b.contextTokens &&
    a.inputTokens === b.inputTokens &&
    a.outputTokens === b.outputTokens &&
    a.startedAt === b.startedAt &&
    a.endedAt === b.endedAt &&
    a.sessionStart === b.sessionStart &&
    a.events.length === b.events.length &&
    a.events.every((event, index) => {
      const other = b.events[index];
      return other !== undefined && sameEvent(event, other);
    })
  );
}

/**
 * The rows of `older` and `newer` together, in `idx` order, one row for each
 * `idx` (the newer wins). A row that does not change keeps its object, so that
 * the view renders only the rows that change (`rowsOf`).
 */
function mergeEvents(
  older: readonly TranscriptEvent[],
  newer: readonly TranscriptEvent[],
): TranscriptEvent[] {
  const byIdx = new Map<number, TranscriptEvent>();
  for (const event of older) byIdx.set(event.idx, event);
  for (const event of newer) {
    const old = byIdx.get(event.idx);
    if (old === undefined || !sameEvent(old, event)) byIdx.set(event.idx, event);
  }
  return [...byIdx.values()].sort((a, b) => a.idx - b.idx);
}

/** What a read gave for one turn: its new rows with a part of the agent, in order. */
type Fresh = {
  parts: TranscriptEvent[];
  /** The last row of the turn, without the texts of subagents, when it is new and has a part. */
  last: TranscriptEvent | null;
};

/**
 * The result of a merge: the new list (the same array when nothing
 * changed), the count of new rows, and what each turn of the read gave.
 */
type Merged = {
  turns: TranscriptTurn[];
  added: number;
  read: Map<string, Fresh>;
};

/** Tells if a row is the text of a subagent. */
function isSubagentText(event: TranscriptEvent): boolean {
  return event.kind === "text" && partOf(event) === null;
}

/** The new rows of `next` (`old`: the turn of the list before the read). */
function freshOf(next: TranscriptTurn, old: TranscriptTurn | undefined): Fresh & { count: number } {
  const known = new Set(old?.events.map((event) => event.idx) ?? []);
  const rows = next.events.filter((event) => !known.has(event.idx));
  const parts = rows.filter((event) => partOf(event) !== null);
  const last = next.events.filter((event) => !isSubagentText(event)).at(-1) ?? null;
  return { count: rows.length, parts, last: last !== null && parts.includes(last) ? last : null };
}

/**
 * Merges turns that a read gave into the list: a turn that the list has gets
 * the newer values and the union of the rows; a new turn goes at the end. A
 * turn that does not change keeps its object, and a merge that changes
 * nothing gives the same array, so that the view renders nothing again.
 */
function mergeTurns(list: TranscriptTurn[], incoming: readonly TranscriptTurn[]): Merged {
  const merged: Merged = { turns: list, added: 0, read: new Map() };
  let turns: TranscriptTurn[] | null = null;
  const at = new Map(list.map((turn, index) => [turn.id, index]));
  for (const turn of incoming) {
    const current = turns ?? list;
    const index = at.get(turn.id);
    const old = index === undefined ? undefined : current[index];
    const next =
      old === undefined
        ? { ...turn, events: mergeEvents([], turn.events) }
        : { ...turn, events: mergeEvents(old.events, turn.events) };
    const { count, ...fresh } = freshOf(next, old);
    merged.added += count;
    merged.read.set(turn.id, fresh);
    if (old !== undefined && index !== undefined && sameTurn(old, next)) continue;
    turns ??= [...list];
    if (index === undefined) {
      at.set(turn.id, turns.length);
      turns.push(next);
    } else {
      turns[index] = next;
    }
  }
  merged.turns = turns ?? list;
  return merged;
}

/**
 * The live tails after a read that started at `seq` (the rules at the top of
 * this file). The same array when nothing changes.
 */
function tailsAfter(state: HistoryState, merged: Merged, seq: number): readonly LiveTail[] {
  /** The new rows that no sealed tail has. */
  const left = new Map([...merged.read].map(([id, fresh]) => [id, [...fresh.parts]]));
  const tails = state.liveTails.filter((tail) => {
    const turn = merged.turns.find((item) => item.id === tail.turnId);
    if (turn !== undefined && turn.endedAt !== null) return false;
    const rows = left.get(tail.turnId);
    if (rows === undefined) return true;
    if (tail.sealedAt !== null) {
      const at = rows.findIndex((event) => {
        const part = partOf(event);
        return part?.kind === tail.kind && part.text.endsWith(tail.text);
      });
      // The parts are in the order of the rows.
      rows.splice(0, at + 1);
      return at < 0 && tail.sealedAt > seq;
    }
    const last = merged.read.get(tail.turnId)?.last ?? null;
    return !rows.some((event) => {
      const part = partOf(event);
      if (part?.kind !== tail.kind) return false;
      // #515: an empty tail (a lost start) is in each row of its kind.
      const holds = tail.text.length > 0 && part.text.includes(tail.text);
      return holds || (event === last && seq === state.activitySeq);
    });
  });
  return tails.length === state.liveTails.length ? state.liveTails : tails;
}

/** The state after a merge: the list, the count of unseen rows, and the live tails. `seq`: `activitySeq` at the start of the read. */
function afterMerge(state: HistoryState, merged: Merged, seq: number): HistoryState {
  const liveTails = tailsAfter(state, merged, seq);
  const before = state.liveTails.at(-1);
  const isOpen = liveTails.at(-1)?.sealedAt === null;
  const newest = merged.turns.at(-1);
  const last = newest === undefined ? null : (merged.read.get(newest.id)?.last ?? null);
  const part = last === null ? null : partOf(last);
  let { storedPart } = state;
  if (!isOpen && newest !== undefined && newest.endedAt === null) {
    if (before?.sealedAt === null && before.turnId === newest.id) {
      storedPart = { turnId: newest.id, kind: before.kind };
    } else if (part !== null && seq === state.activitySeq) {
      storedPart = { turnId: newest.id, kind: part.kind };
    }
  }
  const unseen = state.follow ? 0 : state.unseen + merged.added;
  if (
    merged.turns === state.turns &&
    liveTails === state.liveTails &&
    storedPart === state.storedPart &&
    unseen === state.unseen
  ) {
    return state;
  }
  return { ...state, turns: merged.turns, liveTails, storedPart, unseen };
}

/**
 * #493: tells if the last row of the turn is the part of a `whole` activity:
 * the row starts with `text`, or holds it when the core cut the start
 * (`cut`).
 */
function isStored(
  turn: TranscriptTurn | undefined,
  kind: PartKind,
  text: string,
  cut: boolean,
): boolean {
  const last = turn?.events.filter((event) => !isSubagentText(event)).at(-1);
  const part = last === undefined ? null : partOf(last);
  if (part?.kind !== kind) return false;
  return cut ? part.text.includes(text) : part.text.startsWith(text);
}

/** The state after the `text` or the `thinking` activity `event`. */
function afterPart(state: HistoryState, kind: PartKind, event: ActivityEvent): HistoryState {
  const { turnId, text, whole } = event;
  if (turnId === null || text === null || text.length === 0) return state;
  // The core sends at most the end of a long part: the count of the
  // characters before it shows in words, as above `LIVE_LIMIT`.
  const cut = whole ? (event.skipped ?? 0) : 0;
  const turn = state.turns.find((item) => item.id === turnId);
  if (turn !== undefined && turn.endedAt !== null) return state;
  if (whole && isStored(turn, kind, text, cut > 0)) return state;
  let { activitySeq, storedPart } = state;
  // The core has this part open: it is not the part of a stored row.
  if (whole) storedPart = null;
  let tails = state.liveTails.filter((tail) => tail.turnId === turnId);
  let open = tails.at(-1);
  if (open?.sealedAt !== null) open = undefined;
  const stored = storedPart?.turnId === turnId ? storedPart.kind : null;
  const before = open?.kind ?? stored;
  if (before === kind && open === undefined) return state;
  if (before !== null && before !== kind) {
    activitySeq += 1;
    storedPart = null;
    tails = [...sealTails(tails, turnId, activitySeq)];
    open = undefined;
  }
  tails =
    open === undefined
      ? [...tails, { turnId, kind, text, sealedAt: null, skipped: cut, gap: false }]
      : [
          ...tails.slice(0, -1),
          whole ? { ...open, text, skipped: cut, gap: false } : { ...open, text: open.text + text },
        ];
  return { ...state, activitySeq, storedPart, liveTails: boundTails(tails) };
}

/** The state after the activity `event` of the member. */
function afterActivity(state: HistoryState, event: ActivityEvent): HistoryState {
  if (event.kind === "text" || event.kind === "thinking") {
    return afterPart(state, event.kind, event);
  }
  // The part before this activity is in the store.
  const activitySeq = state.activitySeq + 1;
  const liveTails =
    event.kind === "turn_started"
      ? NO_TAILS
      : sealTails(state.liveTails, event.turnId, activitySeq);
  return { ...state, activitySeq, liveTails, storedPart: null };
}

/**
 * #515: the core dropped activities of the member before `event` (`lost`):
 * the tail where their text belongs gets `gap` (the rules at the top of this
 * file). A part that a stored row has needs no gap.
 */
function markGap(state: HistoryState, event: ActivityEvent): HistoryState {
  const { turnId, kind } = event;
  if (turnId === null) return state;
  const turn = state.turns.find((item) => item.id === turnId);
  if (turn !== undefined && turn.endedAt !== null) return state;
  const tails = [...state.liveTails];
  let at = tails.length - 1;
  while (at >= 0 && tails[at]?.turnId !== turnId) at -= 1;
  if (kind === "text" || kind === "thinking") {
    const open = tails[at];
    if (open === undefined || open.sealedAt !== null || open.kind !== kind) {
      if (state.storedPart?.turnId === turnId && state.storedPart.kind === kind) return state;
      // The start of a part was lost: the part shows with its words.
      const closes = open?.sealedAt === null;
      const activitySeq = closes ? state.activitySeq + 1 : state.activitySeq;
      const sealed = [...sealTails(tails, turnId, activitySeq)];
      // The lost activities can hold the end of the part that this seals.
      const last = sealed.at(-1);
      if (closes && sealed.length === tails.length && last !== undefined) {
        sealed[sealed.length - 1] = { ...last, gap: true };
      }
      const fresh: LiveTail = { turnId, kind, text: "", sealedAt: null, skipped: 0, gap: true };
      return { ...state, activitySeq, storedPart: null, liveTails: [...sealed, fresh] };
    }
  }
  const tail = tails[at];
  if (tail === undefined || tail.gap) return state;
  tails[at] = { ...tail, gap: true };
  return { ...state, liveTails: tails };
}

export function reduceHistory(state: HistoryState, action: HistoryAction): HistoryState {
  switch (action.type) {
    case "header":
      if (action.header.member.id !== state.memberId) return state;
      return { ...state, header: action.header };
    case "member":
      if (state.header === null || action.member.id !== state.memberId) return state;
      return { ...state, header: { ...state.header, member: action.member } };
    case "page": {
      let next: HistoryState;
      if (action.replace) {
        const fresh = mergeTurns([], action.turns);
        const same =
          fresh.turns.length === state.turns.length &&
          fresh.turns.every((turn, index) => {
            const old = state.turns[index];
            return old !== undefined && sameTurn(old, turn);
          });
        next = same ? state : afterMerge({ ...state, turns: [] }, fresh, action.seq);
        if (next.fromStart !== action.fromStart) next = { ...next, fromStart: action.fromStart };
      } else {
        next = afterMerge(state, mergeTurns(state.turns, action.turns), action.seq);
      }
      return next.readError === null ? next : { ...next, readError: null };
    }
    case "older": {
      if (state.turns[0]?.id !== action.before) return state;
      const known = new Set(state.turns.map((turn) => turn.id));
      const older = action.turns.filter((turn) => !known.has(turn.id));
      return { ...state, turns: [...older, ...state.turns], fromStart: action.fromStart };
    }
    case "turn": {
      // Only a turn that the list has: a turn that is not there comes with
      // the next read of the newest turns, in its place.
      if (!state.turns.some((turn) => turn.id === action.turn.id)) return state;
      return afterMerge(state, mergeTurns(state.turns, [action.turn]), action.seq);
    }
    case "activity": {
      const event = action.activity;
      if (event.memberId !== state.memberId) return state;
      const next = afterActivity(state, event);
      return (event.lost ?? 0) > 0 ? markGap(next, event) : next;
    }
    case "follow":
      if (state.follow === action.follow && (!action.follow || state.unseen === 0)) return state;
      return { ...state, follow: action.follow, unseen: action.follow ? 0 : state.unseen };
    case "readError":
      return state.readError === action.error ? state : { ...state, readError: action.error };
    case "marks": {
      // Only the events of the room of the member: the header names it.
      const roomId = state.header?.roomId ?? null;
      const own = action.events.filter((event) => roomId === null || event.roomId === roomId);
      const marks = mergeMarks(state.marks, own, state.memberId);
      return marks === state.marks ? state : { ...state, marks };
    }
  }
}
