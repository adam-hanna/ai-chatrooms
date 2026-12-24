// The state of the agent output window (#459, docs/design-agent-view.md,
// sections 3.3 and 4.2). The window has its own small store: the two
// webviews share no state, and each one reads the core. The UI holds no
// source of truth: each turn and each row comes from the store of the core
// (`read_transcript`, `read_turn`); the live tail is the text of the
// `member://activity` events that the supervisor did not write as a row yet.
//
// Pure functions: no React, no DOM and no call of the core.

import type { ActivityEvent } from "../../bindings/ActivityEvent";
import type { AgentHeader } from "../../bindings/AgentHeader";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import type { CoreError } from "../../core/errors";

export type AgentWindowState = {
  memberId: string;
  header: AgentHeader | null;
  /** Oldest first, no duplicate `id`. */
  turns: TranscriptTurn[];
  fromStart: boolean;
  /** The text of the running turn that has no stored `text` row yet. */
  liveTail: { turnId: string; text: string } | null;
  /** `true`: new rows keep the newest row in view. */
  follow: boolean;
  /** The rows that came while `follow` was false. */
  unseen: number;
  gone: "removed" | "roomDeleted" | null;
  readError: CoreError | null;
};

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
    follow: true,
    unseen: 0,
    gone: null,
    readError: null,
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
  | { type: "page"; turns: TranscriptTurn[]; fromStart: boolean; replace: boolean }
  /** The page before the turn `before` ("Load older turns"). */
  | { type: "older"; turns: TranscriptTurn[]; before: string; fromStart: boolean }
  /** The answer of `read_turn`: the turn with its rows after the last known row. */
  | { type: "turn"; turn: TranscriptTurn }
  /** `member://activity` of the member. */
  | { type: "activity"; activity: ActivityEvent }
  | { type: "follow"; follow: boolean }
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
 * the list is empty, the page has fewer turns than asked for (so it holds
 * each turn of the member), or the oldest turn of the page is in the list.
 */
export function joins(
  turns: readonly TranscriptTurn[],
  page: readonly TranscriptTurn[],
  limit: number,
): boolean {
  if (turns.length === 0 || page.length < limit) {
    return true;
  }
  const oldest = page[0];
  return oldest === undefined || turns.some((turn) => turn.id === oldest.id);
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

/** The result of a merge: the new list, the count of new rows, and the new `text` rows by turn. */
type Merged = { turns: TranscriptTurn[]; added: number; newText: Set<string> };

/**
 * Merges turns that a read gave into the list: a turn that the list has gets
 * the newer values and the union of the rows; a new turn goes at the end.
 */
function mergeTurns(list: readonly TranscriptTurn[], incoming: readonly TranscriptTurn[]): Merged {
  const turns = [...list];
  const at = new Map(turns.map((turn, index) => [turn.id, index]));
  let added = 0;
  const newText = new Set<string>();
  for (const turn of incoming) {
    const index = at.get(turn.id);
    const old = index === undefined ? undefined : turns[index];
    const known = new Set(old?.events.map((event) => event.idx) ?? []);
    const fresh = turn.events.filter((event) => !known.has(event.idx));
    added += fresh.length;
    if (fresh.some((event) => event.kind === "text")) newText.add(turn.id);
    if (index === undefined || old === undefined) {
      at.set(turn.id, turns.length);
      turns.push({ ...turn, events: mergeEvents([], turn.events) });
    } else {
      turns[index] = { ...turn, events: mergeEvents(old.events, turn.events) };
    }
  }
  return { turns, added, newText };
}

/** The state after a merge: the list, the count of unseen rows, and the live tail. */
function afterMerge(state: AgentWindowState, merged: Merged): AgentWindowState {
  const tail = state.liveTail;
  let liveTail = tail;
  if (tail !== null) {
    const turn = merged.turns.find((item) => item.id === tail.turnId);
    // A new stored `text` row holds the text of the tail; a turn that ended
    // has no tail.
    if (merged.newText.has(tail.turnId) || (turn !== undefined && turn.endedAt !== null)) {
      liveTail = null;
    }
  }
  return {
    ...state,
    turns: merged.turns,
    liveTail,
    unseen: state.follow ? 0 : state.unseen + merged.added,
  };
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
      if (action.replace) {
        return {
          ...afterMerge({ ...state, turns: [] }, mergeTurns([], action.turns)),
          fromStart: action.fromStart,
          readError: null,
        };
      }
      return { ...afterMerge(state, mergeTurns(state.turns, action.turns)), readError: null };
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
      return afterMerge(state, mergeTurns(state.turns, [action.turn]));
    }
    case "activity": {
      const event = action.activity;
      if (event.memberId !== state.memberId || state.gone === "roomDeleted") return state;
      if (event.kind === "turn_started") {
        return state.liveTail === null ? state : { ...state, liveTail: null };
      }
      if (
        event.kind !== "text" ||
        event.turnId === null ||
        event.text === null ||
        event.text.length === 0
      ) {
        return state;
      }
      const ended = state.turns.find((turn) => turn.id === event.turnId)?.endedAt;
      if (ended !== undefined && ended !== null) return state;
      const text =
        state.liveTail !== null && state.liveTail.turnId === event.turnId
          ? state.liveTail.text + event.text
          : event.text;
      return { ...state, liveTail: { turnId: event.turnId, text } };
    }
    case "follow":
      if (state.follow === action.follow && (!action.follow || state.unseen === 0)) return state;
      return { ...state, follow: action.follow, unseen: action.follow ? 0 : state.unseen };
    case "readError":
      return state.readError === action.error ? state : { ...state, readError: action.error };
  }
}
