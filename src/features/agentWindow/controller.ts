// The controller of the agent output window (#459, docs/design-agent-view.md,
// sections 3.3 and 4.2). It listens to the events of the core first, then
// reads the header and the newest page, and keeps the window up to date.
//
// The signals (section 4.2). `member://activity` is lossy: the core drops
// its oldest activity event when the lane is full. A permission row comes
// with a state change, and a steered row comes with no signal of its own.
// Thus:
//
// - `tool_call`, `tool_result`, `error` and `turn_completed` of a turn that
//   the window has: read the rows of that turn after its last row
//   (`read_turn`).
// - `turn_started`, `core://resync`, an activity of a turn that the window
//   does not have, and a focus of the window: read the newest page
//   (`read_transcript` of `FOLLOW_PAGE` turns), merge it by turn ID, then
//   read the newest turn when it has not ended. A page that does not join
//   the turns of the window (more than `FOLLOW_PAGE` new turns) is read
//   again with `PAGE_LIMIT` turns, and when that also does not join, it
//   replaces the list. So the window never misses a turn.
// - `member://changed` of the member (`readsAtChange`) comes at each change
//   of the state and of the pending count, so it uses the cheapest read
//   that cannot miss a turn:
//   - The newest turn of the window has not ended: read only its rows after
//     its last row (`read_turn`). This also gets a steered row and a
//     permission row. When that read shows that the turn ended while the
//     member is in a state of a turn, read the newest page: the next turn
//     can have started.
//   - Else, the state changed, or the member is in a state of a turn: read
//     the newest page. A new turn always comes with a change of the state
//     to `running` (and a lost `member://changed` gives a `core://resync`),
//     so the window cannot miss it.
//   - Else (only the pending count or the context changed, and no turn
//     runs): read nothing. No row can have come.
// - At most one read runs at a time. A signal during a read asks for one
//   more read after it; many signals give one read.
//
// The header (`get_agent`) is read at the start and at each resync. The
// events of the member and of its room that come during that read wait in
// an `EventGate` and apply after it ("listen first, then read"), so that an
// older answer never replaces a newer event. `room://deleted` of the room
// ends each read.
//
// #459, issue 5 (d): the marks. After the header and the first page, the
// window reads the room events of its room (`read_room_events`, the newest
// `EVENT_PAGE`), then the pages before them until the oldest event is older
// than the first loaded turn (at most `EVENT_PAGES` pages). It keeps only the
// marks of its member (`isMark`). `room://event` adds each new one. A resync
// reads the events after the newest one that it read, in pages, so that no
// event is lost; "Load older turns" reads the older pages again. The reads go
// through the `EventGate`, as the read of the header.

import type { AgentHeader } from "../../bindings/AgentHeader";
import type { MemberState } from "../../bindings/MemberState";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomEventView } from "../../bindings/RoomEventView";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { toCoreError } from "../../core/errors";
import type { CoreEvent } from "../../core/events";
import { EventGate } from "../../state/gate";
import {
  type AgentWindowAction,
  type AgentWindowState,
  FOLLOW_PAGE,
  initialAgentWindowState,
  isMark,
  joins,
  lastIdx,
  PAGE_LIMIT,
  reduceAgentWindow,
} from "./state";

/** The calls of the core that the agent window makes. */
export type AgentWindowApi = {
  /**
   * Listens to the events of section 3.3 (`AGENT_WINDOW_EVENTS` of
   * `api.ts`). Resolves when each listener exists.
   */
  onCoreEvent(handler: (event: CoreEvent) => void): Promise<() => void>;
  getAgent(memberId: string): Promise<AgentHeader>;
  readTranscript(
    memberId: string,
    beforeTurnId: string | null,
    limit: number | null,
  ): Promise<TranscriptTurn[]>;
  readTurn(memberId: string, turnId: string, afterIdx: number | null): Promise<TranscriptTurn>;
  stopTurn(memberId: string): Promise<void>;
  /** #459, issue 5 (d): the room events of the room of the member (`read_room_events`). */
  readRoomEvents(
    roomId: string,
    afterId: number | null,
    beforeId: number | null,
    limit: number | null,
  ): Promise<RoomEventView[]>;
};

/** The most room events of one `read_room_events` call (`READ_ROOM_EVENTS_LIMIT` of the core). */
export const EVENT_PAGE = 200;

/** The most pages of room events of one read of the marks. */
export const EVENT_PAGES = 5;

export type AgentWindowController = {
  subscribe(listener: () => void): () => void;
  getState(): AgentWindowState;
  /** Listens, then reads. Returns the function that stops the controller. */
  start(): () => void;
  /** Reads the header and the newest page again (a resync, "Read again", a focus of the window). */
  refresh(): void;
  /** Reads the page before the first turn. Rejects with a `CoreError`. */
  loadOlder(): Promise<void>;
  /** The Stop turn of the human. Rejects with a `CoreError`. */
  stopTurn(): Promise<void>;
  setFollow(follow: boolean): void;
};

/** The activity kinds that come after the supervisor wrote a row of the turn. */
const ROW_SIGNALS = new Set(["tool_call", "tool_result", "error", "turn_completed", "plan"]);

/** The member states in which a turn can run or start. */
const TURN_STATES: ReadonlySet<MemberState> = new Set<MemberState>([
  "starting",
  "running",
  "needs_approval",
  "compacting",
]);

/** Tells if the member can be in a turn. */
function inTurn(member: MemberView | undefined): boolean {
  return member !== undefined && TURN_STATES.has(member.state);
}

export function createAgentWindowController(
  memberId: string,
  api: AgentWindowApi,
): AgentWindowController {
  let state = initialAgentWindowState(memberId);
  const listeners = new Set<() => void>();
  const gate = new EventGate<CoreEvent>();
  /** The first page is in the state. */
  let loaded = false;
  /** `room://deleted` of the room: no more reads. */
  let deleted = false;
  /** The listeners of the current `start` exist, and it did not stop. */
  let listening = false;
  /** No more reads: the room is deleted, or the controller stopped. */
  const isEnded = () => deleted || !listening;
  // The reads that wait. One loop runs them, one at a time.
  let running = false;
  let wantHeader = false;
  let wantNewest = false;
  const wantTurns = new Set<string>();
  /** The turns whose read comes from `member://changed`: see `readsAtChange`. */
  const checkNext = new Set<string>();
  // The room events that the window read (issue 5 (d)): the IDs and the time
  // of the oldest one, and whether it has the first event of the room.
  let wantMarks = false;
  let wantOlderMarks = false;
  let newestEvent: number | null = null;
  let oldestEvent: { id: number; at: number } | null = null;
  let eventsFromStart = false;

  function dispatch(action: AgentWindowAction): void {
    const next = reduceAgentWindow(state, action);
    if (next !== state) {
      state = next;
      for (const listener of listeners) listener();
    }
  }

  function fail(reason: unknown): void {
    if (!isEnded()) dispatch({ type: "readError", error: toCoreError(reason) });
  }

  function hasTurn(turnId: string): boolean {
    return state.turns.some((turn) => turn.id === turnId);
  }

  function askNewest(): void {
    wantNewest = true;
    void pump();
  }

  function askTurn(turnId: string): void {
    if (hasTurn(turnId)) {
      wantTurns.add(turnId);
    } else {
      wantNewest = true;
    }
    void pump();
  }

  async function pump(): Promise<void> {
    if (running || !listening) return;
    running = true;
    try {
      while (
        !isEnded() &&
        (wantHeader || wantNewest || wantTurns.size > 0 || wantMarks || wantOlderMarks)
      ) {
        if (wantHeader) {
          wantHeader = false;
          await readHeader();
        } else if (wantNewest || !loaded) {
          wantNewest = false;
          await readNewest();
        } else if (wantMarks || (wantOlderMarks && wantTurns.size === 0)) {
          // A read after the newest event also runs the older loop (review
          // of PR #475, P2-2): a resync and "Load older turns" together read
          // both.
          const older = wantOlderMarks && !wantMarks;
          wantMarks = false;
          wantOlderMarks = false;
          await readMarks(older);
        } else {
          const [turnId] = wantTurns;
          if (turnId === undefined) break;
          wantTurns.delete(turnId);
          await readTurn(turnId);
        }
      }
    } finally {
      running = false;
    }
  }

  async function readHeader(): Promise<void> {
    gate.open();
    try {
      const header = await api.getAgent(memberId);
      if (!isEnded()) dispatch({ type: "header", header });
    } catch (reason: unknown) {
      fail(reason);
    } finally {
      for (const event of gate.close()) handle(event);
    }
  }

  /** Keeps the facts of a page of room events, and gives the marks to the state. */
  function takeEvents(page: readonly RoomEventView[]): void {
    for (const event of page) {
      if (newestEvent === null || event.id > newestEvent) newestEvent = event.id;
      if (oldestEvent === null || event.id < oldestEvent.id) {
        oldestEvent = { id: event.id, at: event.createdAt };
      }
    }
    dispatch({ type: "marks", events: page });
  }

  /**
   * Reads the room events (the rules at the top of this file). `older`: only
   * the pages before the oldest event that the window read.
   */
  async function readMarks(older: boolean): Promise<void> {
    const roomId = state.header?.roomId;
    if (roomId === undefined) return;
    gate.open();
    try {
      if (!older) {
        if (newestEvent === null) {
          const page = await api.readRoomEvents(roomId, null, null, EVENT_PAGE);
          if (isEnded()) return;
          if (page.length < EVENT_PAGE) eventsFromStart = true;
          takeEvents(page);
        } else {
          for (let count = 0; count < EVENT_PAGES; count += 1) {
            const page = await api.readRoomEvents(roomId, newestEvent, null, EVENT_PAGE);
            if (isEnded()) return;
            takeEvents(page);
            if (page.length < EVENT_PAGE) break;
          }
        }
      }
      for (let count = 0; count < EVENT_PAGES; count += 1) {
        const first = state.turns[0];
        const oldest = oldestEvent;
        // Enough: the events reach back to the first loaded turn.
        if (eventsFromStart || oldest === null) break;
        if (first === undefined || oldest.at <= first.startedAt) break;
        const page = await api.readRoomEvents(roomId, null, oldest.id, EVENT_PAGE);
        if (isEnded()) return;
        if (page.length < EVENT_PAGE) eventsFromStart = true;
        takeEvents(page);
      }
    } catch (reason: unknown) {
      fail(reason);
    } finally {
      for (const event of gate.close()) handle(event);
    }
  }

  async function readNewest(): Promise<void> {
    try {
      if (!loaded) {
        const seq = state.activitySeq;
        const page = await api.readTranscript(memberId, null, PAGE_LIMIT);
        if (isEnded()) return;
        loaded = true;
        // A turn read that waits now has its rows in the page.
        wantTurns.clear();
        dispatch({
          type: "page",
          turns: page,
          fromStart: page.length < PAGE_LIMIT,
          replace: true,
          seq,
        });
      } else {
        let seq = state.activitySeq;
        let page = await api.readTranscript(memberId, null, FOLLOW_PAGE);
        if (isEnded()) return;
        let limit = FOLLOW_PAGE;
        if (!joins(state.turns, page, limit)) {
          seq = state.activitySeq;
          page = await api.readTranscript(memberId, null, PAGE_LIMIT);
          if (isEnded()) return;
          limit = PAGE_LIMIT;
        }
        const replace = !joins(state.turns, page, limit);
        dispatch({
          type: "page",
          turns: page,
          fromStart: replace ? page.length < PAGE_LIMIT : state.fromStart,
          replace,
          seq,
        });
        for (const turn of page) wantTurns.delete(turn.id);
      }
      const newest = state.turns.at(-1);
      if (newest !== undefined && newest.endedAt === null) {
        await readTurn(newest.id);
      }
    } catch (reason: unknown) {
      fail(reason);
    }
  }

  async function readTurn(turnId: string): Promise<void> {
    const turn = state.turns.find((item) => item.id === turnId);
    if (turn === undefined) {
      wantNewest = true;
      return;
    }
    try {
      const seq = state.activitySeq;
      const rows = await api.readTurn(memberId, turnId, lastIdx(turn));
      if (isEnded()) return;
      dispatch({ type: "turn", turn: rows, seq });
      // `member://changed`: the turn ended, and the member can be in the
      // next turn.
      if (rows.endedAt !== null && checkNext.has(turnId)) {
        checkNext.delete(turnId);
        if (inTurn(state.header?.member)) wantNewest = true;
      }
    } catch (reason: unknown) {
      // `invalid`: the turn is not a turn of this member, or its row is not
      // written yet. The next signal reads again.
      if (toCoreError(reason).kind !== "invalid") fail(reason);
    }
  }

  /** Tells if an event is about this member or its room. */
  function mine(event: CoreEvent): boolean {
    const roomId = state.header?.roomId ?? null;
    switch (event.name) {
      case "member://activity":
        return event.payload.memberId === memberId;
      case "member://changed":
        return event.payload.id === memberId;
      case "room://changed":
        return roomId === null || event.payload.id === roomId;
      case "room://deleted":
        return roomId === null || event.payload.roomId === roomId;
      // Issue 5 (d): before the header, the room is not known; the read of
      // the marks comes after the header and holds the event.
      case "room://event":
        return (
          roomId !== null && event.payload.roomId === roomId && isMark(event.payload, memberId)
        );
      case "core://resync":
        return true;
      default:
        return false;
    }
  }

  function handle(event: CoreEvent): void {
    if (isEnded() || !mine(event)) return;
    if (!gate.pass(event)) return;
    switch (event.name) {
      case "member://activity": {
        const activity = event.payload;
        dispatch({ type: "activity", activity });
        if (activity.kind === "turn_started" || activity.turnId === null) {
          if (activity.kind !== "text") askNewest();
        } else if (ROW_SIGNALS.has(activity.kind)) {
          askTurn(activity.turnId);
        }
        return;
      }
      case "member://changed": {
        const before = state.header?.member;
        dispatch({ type: "member", member: event.payload });
        readsAtChange(before, event.payload);
        return;
      }
      case "room://changed":
        dispatch({ type: "room", room: event.payload });
        return;
      case "room://deleted":
        if (state.header === null || event.payload.roomId !== state.header.roomId) return;
        deleted = true;
        wantTurns.clear();
        dispatch({ type: "roomDeleted" });
        return;
      case "room://event":
        dispatch({ type: "marks", events: [event.payload] });
        return;
      case "core://resync":
        refresh();
        return;
      default:
        return;
    }
  }

  /** The read at `member://changed` (the rules at the top of this file). */
  function readsAtChange(before: MemberView | undefined, after: MemberView): void {
    if (!loaded) {
      askNewest();
      return;
    }
    const newest = state.turns.at(-1);
    if (newest !== undefined && newest.endedAt === null) {
      checkNext.add(newest.id);
      askTurn(newest.id);
    } else if (before === undefined || before.state !== after.state || inTurn(after)) {
      askNewest();
    }
  }

  function refresh(): void {
    if (isEnded()) return;
    wantHeader = true;
    wantNewest = true;
    wantMarks = true;
    void pump();
  }

  return {
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    getState: () => state,
    start() {
      let stopped = false;
      let unlisten: (() => void) | null = null;
      api.onCoreEvent(handle).then(
        (remove) => {
          if (stopped) {
            remove();
            return;
          }
          unlisten = remove;
          listening = true;
          wantHeader = true;
          wantNewest = true;
          wantMarks = true;
          void pump();
        },
        (reason: unknown) => {
          if (!stopped) dispatch({ type: "readError", error: toCoreError(reason) });
        },
      );
      return () => {
        stopped = true;
        listening = false;
        unlisten?.();
      };
    },
    refresh,
    async loadOlder() {
      const first = state.turns[0];
      if (first === undefined || state.fromStart || deleted) return;
      try {
        const page = await api.readTranscript(memberId, first.id, PAGE_LIMIT);
        dispatch({
          type: "older",
          turns: page,
          before: first.id,
          fromStart: page.length < PAGE_LIMIT,
        });
        // The marks of the older turns.
        wantOlderMarks = true;
        void pump();
      } catch (reason: unknown) {
        throw toCoreError(reason);
      }
    },
    async stopTurn() {
      try {
        await api.stopTurn(memberId);
      } catch (reason: unknown) {
        throw toCoreError(reason);
      }
    },
    setFollow(follow) {
      dispatch({ type: "follow", follow });
    },
  };
}
