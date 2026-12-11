// @vitest-environment node
// The M3 parts of the reducer (docs/design-m3.md, section 13.3): the open
// approvals, the room event that replaces one with the same `id`, the
// transcript of one member, the defaults for new agents and the settings
// view.

import { describe, expect, test } from "vitest";
import type { RoomEventView } from "../bindings/RoomEventView";
import { CoreError } from "../core/errors";
import { AGENT_DEFAULTS } from "./fakeCore";
import { type Action, initialState, reduce, type UiState } from "./reducer";
import {
  approval,
  approvalChanged,
  messages,
  ROOM_ID,
  snapshot,
  summary,
  turn,
  turns,
} from "./testing";

function run(state: UiState, ...actions: Action[]): UiState {
  return actions.reduce(reduce, state);
}

function ids(state: UiState): string[] {
  return state.approvals.map((item) => item.id);
}

/** One room that shows with messages 1 to 3 and the members `human` and `impl`. */
function oneRoom(): UiState {
  return run(
    initialState,
    { type: "rooms", rooms: [summary({ lastSeq: 3 })] },
    { type: "snapshot", snapshot: snapshot(), messages: messages(1, 3), events: [] },
  );
}

describe("approvals", () => {
  test("an open request is added, the oldest first, also before the first snapshot", () => {
    const state = run(
      initialState,
      { type: "event", event: approvalChanged(approval("b", { createdAt: 20 })) },
      { type: "event", event: approvalChanged(approval("a", { createdAt: 10 })) },
      { type: "event", event: approvalChanged(approval("c", { createdAt: 20 })) },
    );
    expect(ids(state)).toEqual(["a", "b", "c"]);
  });

  test("several open requests of one member stay side by side", () => {
    const state = run(
      initialState,
      { type: "event", event: approvalChanged(approval("a", { createdAt: 1 })) },
      { type: "event", event: approvalChanged(approval("b", { createdAt: 2 })) },
    );
    expect(state.approvals.map((item) => [item.id, item.memberId])).toEqual([
      ["a", "impl"],
      ["b", "impl"],
    ]);
  });

  test("an open request with a known id replaces the row", () => {
    const state = run(
      initialState,
      { type: "event", event: approvalChanged(approval("a", { createdAt: 1 })) },
      { type: "event", event: approvalChanged(approval("b", { createdAt: 2 })) },
      { type: "event", event: approvalChanged(approval("a", { createdAt: 1, note: "new" })) },
    );
    expect(ids(state)).toEqual(["a", "b"]);
    expect(state.approvals[0]?.note).toBe("new");
  });

  test.each(["allowed", "denied", "closed"] as const)(
    "a request in %s removes the row",
    (closed) => {
      const state = run(
        initialState,
        { type: "event", event: approvalChanged(approval("a", { createdAt: 1 })) },
        { type: "event", event: approvalChanged(approval("b", { createdAt: 2 })) },
        { type: "event", event: approvalChanged(approval("a", { state: closed })) },
      );
      expect(ids(state)).toEqual(["b"]);
    },
  );

  test("a closed request that the list does not hold changes nothing", () => {
    const before = run(initialState, {
      type: "event",
      event: approvalChanged(approval("a")),
    });
    const after = reduce(before, {
      type: "event",
      event: approvalChanged(approval("x", { state: "denied" })),
    });
    expect(after).toBe(before);
  });

  test("list_approvals replaces the rows (resync): a lost close goes, a lost open comes", () => {
    const before = run(
      initialState,
      { type: "event", event: approvalChanged(approval("gone", { createdAt: 1 })) },
      { type: "event", event: approvalChanged(approval("kept", { createdAt: 2 })) },
    );
    const after = reduce(before, {
      type: "approvals",
      approvals: [approval("new", { createdAt: 3 }), approval("kept", { createdAt: 2 })],
    });
    expect(ids(after)).toEqual(["kept", "new"]);
  });

  test("the list keeps only open rows, with no duplicate, and clears the read error", () => {
    const failed = reduce(initialState, {
      type: "readFailed",
      read: "approvals",
      error: new CoreError("database", "locked"),
    });
    const state = reduce(failed, {
      type: "approvals",
      approvals: [
        approval("a", { createdAt: 2 }),
        approval("b", { createdAt: 1, state: "denied" }),
        approval("a", { createdAt: 2, tool: "Write" }),
      ],
    });
    expect(state.approvals.map((item) => [item.id, item.tool])).toEqual([["a", "Write"]]);
    expect(state.readErrors.approvals).toBeNull();
  });

  test("the approvals of all rooms stay when the user selects another room", () => {
    const state = run(
      oneRoom(),
      { type: "event", event: approvalChanged(approval("a", { roomId: "room-2" })) },
      { type: "select", roomId: "room-2" },
    );
    expect(ids(state)).toEqual(["a"]);
  });
});

describe("room events", () => {
  function roomEvent(id: number, at: number): RoomEventView {
    return { id, roomId: ROOM_ID, atSeq: 3, kind: { type: "resumed" }, createdAt: at };
  }

  test("a room event with an id that the cache has replaces it (MeasureCompaction)", () => {
    const state = run(
      oneRoom(),
      { type: "event", event: { name: "room://event", payload: roomEvent(1, 10) } },
      { type: "event", event: { name: "room://event", payload: roomEvent(2, 20) } },
      { type: "event", event: { name: "room://event", payload: roomEvent(1, 99) } },
    );
    expect(state.room?.events.map((item) => [item.id, item.createdAt])).toEqual([
      [1, 99],
      [2, 20],
    ]);
  });
});

describe("the transcript", () => {
  function open(): UiState {
    return reduce(oneRoom(), { type: "openTranscript", memberId: "impl" });
  }

  function page(state: UiState, list = turns(1, 3), older = false, fromStart = true): UiState {
    return reduce(state, {
      type: "transcript",
      memberId: "impl",
      turns: list,
      fromStart,
      older,
    });
  }

  function turnIds(state: UiState): string[] {
    return state.transcript?.turns.map((item) => item.id) ?? [];
  }

  test("opens empty, then the last page fills it", () => {
    const opened = open();
    expect(opened.transcript).toEqual({ memberId: "impl", turns: [], fromStart: false });
    const state = page(opened);
    expect(turnIds(state)).toEqual(["t1", "t2", "t3"]);
    expect(state.transcript?.fromStart).toBe(true);
  });

  test("a page of another member is dropped", () => {
    const state = open();
    const after = reduce(state, {
      type: "transcript",
      memberId: "rev",
      turns: turns(1, 2),
      fromStart: true,
      older: false,
    });
    expect(after).toBe(state);
  });

  test("an older page goes before the first turn, with no duplicate", () => {
    const last = page(open(), turns(5, 7), false, false);
    const state = page(last, turns(2, 5), true, false);
    expect(turnIds(state)).toEqual(["t2", "t3", "t4", "t5", "t6", "t7"]);
    expect(state.transcript?.fromStart).toBe(false);
    const first = page(state, turns(1, 1), true, true);
    expect(turnIds(first)).toEqual(["t1", "t2", "t3", "t4", "t5", "t6", "t7"]);
    expect(first.transcript?.fromStart).toBe(true);
  });

  test("the last page again replaces its turns, adds the new ones and keeps the older pages", () => {
    const loaded = page(page(open(), turns(5, 7), false, false), turns(2, 4), true, false);
    const done = turn("t7", { startedAt: 7, state: "completed", outputTokens: 12 });
    const state = page(loaded, [...turns(5, 6), done, ...turns(8, 8)], false, false);
    expect(turnIds(state)).toEqual(["t2", "t3", "t4", "t5", "t6", "t7", "t8"]);
    expect(state.transcript?.turns.find((item) => item.id === "t7")?.outputTokens).toBe(12);
    expect(state.transcript?.fromStart).toBe(false);
  });

  test("a last page that does not join the cache replaces it", () => {
    const loaded = page(open(), turns(1, 3), false, true);
    const state = page(loaded, turns(60, 62), false, false);
    expect(turnIds(state)).toEqual(["t60", "t61", "t62"]);
    expect(state.transcript?.fromStart).toBe(false);
  });

  test("an empty last page: the member has no turn", () => {
    const state = page(open(), [], false, true);
    expect(state.transcript).toEqual({ memberId: "impl", turns: [], fromStart: true });
  });

  test("a read error is kept, and a page clears it", () => {
    const failed = reduce(open(), {
      type: "readFailed",
      read: "transcript",
      error: new CoreError("internal", "no"),
    });
    expect(failed.readErrors.transcript).not.toBeNull();
    expect(page(failed).readErrors.transcript).toBeNull();
  });

  test("close and a switch of the room drop the drawer", () => {
    const state = page(open());
    expect(reduce(state, { type: "closeTranscript" }).transcript).toBeNull();
    expect(reduce(state, { type: "select", roomId: "room-2" }).transcript).toBeNull();
  });

  test("a snapshot of the same room keeps the drawer, one of another room drops it", () => {
    const state = page(open());
    const same = reduce(state, { type: "snapshot", snapshot: snapshot(), messages: [] });
    expect(turnIds(same)).toEqual(["t1", "t2", "t3"]);
    const other = reduce(state, {
      type: "snapshot",
      snapshot: { room: summary({ id: "room-2" }), members: [] },
      messages: [],
    });
    expect(other.transcript).toBeNull();
  });
});

describe("the settings", () => {
  test("the settings view opens and closes, and a room selection shows the room", () => {
    const settings = reduce(oneRoom(), { type: "view", view: "settings" });
    expect(settings.view).toBe("settings");
    expect(reduce(settings, { type: "view", view: "room" }).view).toBe("room");
    expect(reduce(settings, { type: "select", roomId: ROOM_ID }).view).toBe("room");
  });

  test("the defaults come from a read and clear its error", () => {
    const failed = reduce(initialState, {
      type: "readFailed",
      read: "agentDefaults",
      error: new CoreError("database", "locked"),
    });
    const state = reduce(failed, { type: "agentDefaults", defaults: AGENT_DEFAULTS });
    expect(state.agentDefaults).toEqual(AGENT_DEFAULTS);
    expect(state.readErrors.agentDefaults).toBeNull();
  });
});
