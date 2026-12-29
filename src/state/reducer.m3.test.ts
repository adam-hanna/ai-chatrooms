// @vitest-environment node
// The M3 parts of the reducer (docs/design-m3.md, section 13.3): the open
// approvals, the room event that replaces one with the same `id`, the
// defaults for new agents and the settings view.

import { describe, expect, test } from "vitest";
import type { RoomEventView } from "../bindings/RoomEventView";
import { CoreError } from "../core/errors";
import { AGENT_DEFAULTS } from "./fakeCore";
import { type Action, initialState, reduce, type UiState } from "./reducer";
import { approval, approvalChanged, messages, ROOM_ID, snapshot, summary } from "./testing";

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
