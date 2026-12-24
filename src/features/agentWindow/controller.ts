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
// - `turn_started`, each `member://changed` of the member, `core://resync`,
//   an activity of a turn that the window does not have, and a focus of the
//   window: read the newest page (`read_transcript` of `FOLLOW_PAGE`
//   turns), merge it by turn ID, then read the newest turn when it has not
//   ended. A page that does not join the turns of the window (more than
//   `FOLLOW_PAGE` new turns) is read again with `PAGE_LIMIT` turns, and
//   when that also does not join, it replaces the list. So the window never
//   misses a turn.
// - At most one read runs at a time. A signal during a read asks for one
//   more read after it; many signals give one read.
//
// The header (`get_agent`) is read at the start and at each resync. The
// events of the member and of its room that come during that read wait in
// an `EventGate` and apply after it ("listen first, then read"), so that an
// older answer never replaces a newer event. `room://deleted` of the room
// ends each read.

import type { AgentHeader } from "../../bindings/AgentHeader";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { toCoreError } from "../../core/errors";
import type { CoreEvent } from "../../core/events";
import { EventGate } from "../../state/gate";
import {
  type AgentWindowAction,
  type AgentWindowState,
  FOLLOW_PAGE,
  initialAgentWindowState,
  joins,
  lastIdx,
  PAGE_LIMIT,
  reduceAgentWindow,
} from "./state";

/** The calls of the core that the agent window makes. */
export type AgentWindowApi = {
  /** Listens to each event of the core. Resolves when each listener exists. */
  onCoreEvent(handler: (event: CoreEvent) => void): Promise<() => void>;
  getAgent(memberId: string): Promise<AgentHeader>;
  readTranscript(
    memberId: string,
    beforeTurnId: string | null,
    limit: number | null,
  ): Promise<TranscriptTurn[]>;
  readTurn(memberId: string, turnId: string, afterIdx: number | null): Promise<TranscriptTurn>;
  stopTurn(memberId: string): Promise<void>;
};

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
const ROW_SIGNALS = new Set(["tool_call", "tool_result", "error", "turn_completed"]);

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
      while (!isEnded() && (wantHeader || wantNewest || wantTurns.size > 0)) {
        if (wantHeader) {
          wantHeader = false;
          await readHeader();
        } else if (wantNewest || !loaded) {
          wantNewest = false;
          await readNewest();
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

  async function readNewest(): Promise<void> {
    try {
      if (!loaded) {
        const page = await api.readTranscript(memberId, null, PAGE_LIMIT);
        if (isEnded()) return;
        loaded = true;
        // A turn read that waits now has its rows in the page.
        wantTurns.clear();
        dispatch({ type: "page", turns: page, fromStart: page.length < PAGE_LIMIT, replace: true });
      } else {
        let page = await api.readTranscript(memberId, null, FOLLOW_PAGE);
        if (isEnded()) return;
        let limit = FOLLOW_PAGE;
        if (!joins(state.turns, page, limit)) {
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
      const rows = await api.readTurn(memberId, turnId, lastIdx(turn));
      if (!isEnded()) dispatch({ type: "turn", turn: rows });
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
      case "member://changed":
        dispatch({ type: "member", member: event.payload });
        askNewest();
        return;
      case "room://changed":
        dispatch({ type: "room", room: event.payload });
        return;
      case "room://deleted":
        if (state.header === null || event.payload.roomId !== state.header.roomId) return;
        deleted = true;
        wantTurns.clear();
        dispatch({ type: "roomDeleted" });
        return;
      case "core://resync":
        refresh();
        return;
      default:
        return;
    }
  }

  function refresh(): void {
    if (isEnded()) return;
    wantHeader = true;
    wantNewest = true;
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
