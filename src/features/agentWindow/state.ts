// The state of the agent output window (#459, docs/design-agent-view.md,
// sections 3.3 and 4.2). The window has its own small store: the two
// webviews share no state, and each one reads the core. The UI holds no
// source of truth: each turn and each row comes from the store of the core
// (`read_transcript`, `read_turn`); the live tail is the text of the
// `member://activity` events that the supervisor did not write as a row yet.
//
// The live tail and the stored rows. The supervisor writes the `text` row of
// a part of the text (`flush_text`) only before a row of another kind or the
// end of the turn, and then sends the last joined text of that part, then the
// activity of the other kind. Thus:
//
// - An activity of another kind seals the tail: its text is in the store.
//   The next `text` activity starts a new tail.
// - A read that gives a new `text` row as the last row of the turn, with no
//   activity of another kind during the read, stored the text of the open
//   tail: the tail clears, and each `text` activity of that turn is dropped
//   until the next activity of another kind (`textStored`). So the late last
//   text of the part does not start a tail that repeats the row.
// - A read that gives a new `text` row before other rows (an older part)
//   does not clear an open tail: the tail is the text of a later part.
// - A `text` row with `parent` is the text of a subagent (#459, issue 5
//   (c)). It has no activity and is not in the tail, so these rules ignore
//   it. The supervisor writes a `plan` row with the activity `plan`, which
//   seals the tail as each other kind does (review of PR #475, P2-1).
//
// #459, issue 5 (d): the marks. The window keeps the room events of its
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
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import type { CoreError } from "../../core/errors";
import { clockTime } from "../members/memberText";
import { eventParts, type Part } from "../timeline/describe";
import { isSubagentText } from "../transcript/transcriptView";

export type AgentWindowState = {
  memberId: string;
  header: AgentHeader | null;
  /** Oldest first, no duplicate `id`. */
  turns: TranscriptTurn[];
  fromStart: boolean;
  /** The text of the running turn that has no stored `text` row yet. */
  liveTail: LiveTail | null;
  /**
   * The count of the activities of the member that are not `text`. A read
   * takes it at its start: when it changed, an activity came during the
   * read.
   */
  activitySeq: number;
  /** The turn whose last `text` activities are in a stored row: they are dropped. */
  textStored: string | null;
  /** `true`: new rows keep the newest row in view. */
  follow: boolean;
  /** The rows that came while `follow` was false. */
  unseen: number;
  gone: "removed" | "roomDeleted" | null;
  readError: CoreError | null;
  /** #459, issue 5 (d): the room events of the member that show as marks, by `id`, oldest first. */
  marks: RoomEventView[];
};

/** #459, issue 5 (d): the kinds of the room events that show as marks in the window. */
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

/** The text for the moderator in a mark: the window knows only its own member. */
export const MODERATOR_TEXT = "The moderator";

/**
 * The text of a mark: the timeline text of the event (`eventParts`), with
 * the member of the window as the only known member. A control of the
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

/**
 * The text of a running turn that the store does not have yet. `sealed`: an
 * activity of another kind came after it, so its text is in the store.
 */
export type LiveTail = { turnId: string; text: string; sealed: boolean };

/** The count of newest turns that a follow read takes (section 4.2). */
export const FOLLOW_PAGE = 5;

/** The most turns of one `read_transcript` call (`TRANSCRIPT_PAGE_LIMIT` of the core). */
export const PAGE_LIMIT = 50;

export function initialAgentWindowState(memberId: string): AgentWindowState {
  return {
    memberId,
    header: null,
    turns: [],
    fromStart: false,
    liveTail: null,
    activitySeq: 0,
    textStored: null,
    follow: true,
    unseen: 0,
    gone: null,
    readError: null,
    marks: [],
  };
}

export type AgentWindowAction =
  /** The answer of `get_agent`. */
  | { type: "header"; header: AgentHeader }
  /** `member://changed` of the member. */
  | { type: "member"; member: MemberView }
  /** `room://changed` of the room of the member. */
  | { type: "room"; room: RoomSummary }
  /** `room://deleted` of the room of the member. */
  | { type: "roomDeleted" }
  /**
   * A page of the newest turns. `replace`: the page is the new list (the
   * first read, or a follow read that does not join the turns that the
   * window has). Else the page is merged by turn ID.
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

/** The rows of `older` and `newer` together, in `idx` order, one row for each `idx` (the newer wins). */
function mergeEvents(
  older: readonly TranscriptEvent[],
  newer: readonly TranscriptEvent[],
): TranscriptEvent[] {
  const byIdx = new Map<number, TranscriptEvent>();
  for (const event of older) byIdx.set(event.idx, event);
  for (const event of newer) byIdx.set(event.idx, event);
  return [...byIdx.values()].sort((a, b) => a.idx - b.idx);
}

/**
 * The result of a merge: the new list (the same array when nothing
 * changed), the count of new rows, the turns with a new `text` row, and the
 * turns whose last row is a new `text` row.
 */
type Merged = {
  turns: TranscriptTurn[];
  added: number;
  newText: Set<string>;
  lastText: Set<string>;
};

/** Adds the counts of the new rows of `turn` (`old`: the turn of the list) to `merged`. */
function countFresh(merged: Merged, turn: TranscriptTurn, old: TranscriptTurn | undefined): void {
  const known = new Set(old?.events.map((event) => event.idx) ?? []);
  const fresh = turn.events.filter((event) => !known.has(event.idx));
  merged.added += fresh.length;
  if (fresh.some(isAgentText)) merged.newText.add(turn.id);
}

/** Tells if a row is a `text` row of the agent, not the text of a subagent. */
function isAgentText(event: TranscriptEvent): boolean {
  return event.kind === "text" && !isSubagentText(event);
}

/**
 * Merges turns that a read gave into the list: a turn that the list has gets
 * the newer values and the union of the rows; a new turn goes at the end. A
 * turn that does not change keeps its object, and a merge that changes
 * nothing gives the same array, so that the view renders nothing again.
 */
function mergeTurns(list: TranscriptTurn[], incoming: readonly TranscriptTurn[]): Merged {
  const merged: Merged = { turns: list, added: 0, newText: new Set(), lastText: new Set() };
  let turns: TranscriptTurn[] | null = null;
  const at = new Map(list.map((turn, index) => [turn.id, index]));
  for (const turn of incoming) {
    const current = turns ?? list;
    const index = at.get(turn.id);
    const old = index === undefined ? undefined : current[index];
    countFresh(merged, turn, old);
    const next =
      old === undefined
        ? { ...turn, events: mergeEvents([], turn.events) }
        : { ...turn, events: mergeEvents(old.events, turn.events) };
    // The last row that is not the text of a subagent.
    const last = next.events.filter((event) => !isSubagentText(event)).at(-1);
    if (
      last !== undefined &&
      last.kind === "text" &&
      !(old?.events.some((event) => event.idx === last.idx) ?? false)
    ) {
      merged.lastText.add(turn.id);
    }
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
 * The state after a merge: the list, the count of unseen rows, and the live
 * tail (the rules at the top of this file). `quiet`: no activity of another
 * kind came during the read.
 */
function afterMerge(state: AgentWindowState, merged: Merged, quiet: boolean): AgentWindowState {
  const tail = state.liveTail;
  let liveTail = tail;
  if (tail !== null) {
    const turn = merged.turns.find((item) => item.id === tail.turnId);
    const ended = turn !== undefined && turn.endedAt !== null;
    const stored =
      merged.newText.has(tail.turnId) &&
      (tail.sealed || (quiet && merged.lastText.has(tail.turnId)));
    if (ended || stored) liveTail = null;
  }
  const newest = merged.turns.at(-1);
  const textStored =
    quiet && newest !== undefined && newest.endedAt === null && merged.lastText.has(newest.id)
      ? newest.id
      : state.textStored;
  const unseen = state.follow ? 0 : state.unseen + merged.added;
  if (
    merged.turns === state.turns &&
    liveTail === state.liveTail &&
    textStored === state.textStored &&
    unseen === state.unseen
  ) {
    return state;
  }
  return { ...state, turns: merged.turns, liveTail, textStored, unseen };
}

function goneOf(state: AgentWindowState, member: MemberView): AgentWindowState["gone"] {
  if (state.gone === "roomDeleted") return "roomDeleted";
  return member.removed ? "removed" : null;
}

export function reduceAgentWindow(
  state: AgentWindowState,
  action: AgentWindowAction,
): AgentWindowState {
  switch (action.type) {
    case "header":
      if (action.header.member.id !== state.memberId) return state;
      return { ...state, header: action.header, gone: goneOf(state, action.header.member) };
    case "member":
      if (state.header === null || action.member.id !== state.memberId) return state;
      return {
        ...state,
        header: { ...state.header, member: action.member },
        gone: goneOf(state, action.member),
      };
    case "room":
      if (state.header === null || action.room.id !== state.header.roomId) return state;
      return {
        ...state,
        header: { ...state.header, roomName: action.room.name, roomState: action.room.state },
      };
    case "roomDeleted":
      return { ...state, gone: "roomDeleted", liveTail: null };
    case "page": {
      const quiet = action.seq === state.activitySeq;
      let next: AgentWindowState;
      if (action.replace) {
        const fresh = mergeTurns([], action.turns);
        const same =
          fresh.turns.length === state.turns.length &&
          fresh.turns.every((turn, index) => {
            const old = state.turns[index];
            return old !== undefined && sameTurn(old, turn);
          });
        next = same ? state : afterMerge({ ...state, turns: [] }, fresh, quiet);
        if (next.fromStart !== action.fromStart) next = { ...next, fromStart: action.fromStart };
      } else {
        next = afterMerge(state, mergeTurns(state.turns, action.turns), quiet);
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
      return afterMerge(
        state,
        mergeTurns(state.turns, [action.turn]),
        action.seq === state.activitySeq,
      );
    }
    case "activity": {
      const event = action.activity;
      if (event.memberId !== state.memberId || state.gone === "roomDeleted") return state;
      if (event.kind !== "text") {
        // The text before this activity is in the store.
        const tail = state.liveTail;
        let liveTail = tail;
        if (event.kind === "turn_started") {
          liveTail = null;
        } else if (
          tail !== null &&
          !tail.sealed &&
          (event.turnId === null || tail.turnId === event.turnId)
        ) {
          liveTail = { ...tail, sealed: true };
        }
        return { ...state, activitySeq: state.activitySeq + 1, liveTail, textStored: null };
      }
      if (event.turnId === null || event.text === null || event.text.length === 0) {
        return state;
      }
      if (state.textStored === event.turnId) return state;
      const ended = state.turns.find((turn) => turn.id === event.turnId)?.endedAt;
      if (ended !== undefined && ended !== null) return state;
      const tail = state.liveTail;
      const text =
        tail !== null && tail.turnId === event.turnId && !tail.sealed
          ? tail.text + event.text
          : event.text;
      return { ...state, liveTail: { turnId: event.turnId, text, sealed: false } };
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
