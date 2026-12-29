// @vitest-environment node
// The reducer with several rooms (docs/design-m2.md, section 11.3): the
// summaries of all rooms, the switch of the room, the room events and the
// view.

import { describe, expect, test } from "vitest";
import type { RoomEventKind } from "../bindings/RoomEventKind";
import type { RoomEventView } from "../bindings/RoomEventView";
import { CoreError } from "../core/errors";
import type { CoreEvent } from "../core/events";
import {
  type Action,
  eventsMissing,
  initialState,
  type RoomCache,
  reduce,
  type UiState,
} from "./reducer";
import {
  activity,
  activityEvent,
  appended,
  member,
  memberChanged,
  message,
  messages,
  ROOM_ID,
  roomChanged,
  snapshot,
  summary,
} from "./testing";

const OTHER = "room-2";

function defined(room: RoomCache | null | undefined): RoomCache {
  if (room === null || room === undefined) {
    throw new Error("no room cache");
  }
  return room;
}

function run(state: UiState, ...actions: Action[]): UiState {
  return actions.reduce(reduce, state);
}

function roomEvent(id: number, roomId = ROOM_ID, kind: RoomEventKind = { type: "resumed" }) {
  const payload: RoomEventView = { id, roomId, atSeq: id, kind, createdAt: id };
  return { name: "room://event", payload } satisfies CoreEvent;
}

/** Two rooms; the first one shows with messages 1 to 3. */
function twoRooms(): UiState {
  return run(
    initialState,
    {
      type: "rooms",
      rooms: [summary({ lastSeq: 3 }), summary({ id: OTHER, name: "Other", lastSeq: 5 })],
    },
    { type: "snapshot", snapshot: snapshot(), messages: messages(1, 3), events: [] },
  );
}

describe("an event of another room changes only its summary", () => {
  test("room://changed replaces the summary of that room", () => {
    const before = twoRooms();
    const changed = summary({ id: OTHER, name: "Other", state: "paused", lastSeq: 5 });
    const after = reduce(before, { type: "event", event: roomChanged(changed) });
    expect(after.rooms[OTHER]).toEqual(changed);
    expect(after.rooms[ROOM_ID]).toBe(before.rooms[ROOM_ID]);
    expect(after.room).toBe(before.room);
    expect(after.activeRoomId).toBe(ROOM_ID);
  });

  test("message://appended raises lastSeq of that room and leaves the cache", () => {
    const before = twoRooms();
    const after = reduce(before, {
      type: "event",
      event: appended(message(6, { roomId: OTHER })),
    });
    expect(after.rooms[OTHER]?.lastSeq).toBe(6);
    expect(after.rooms[ROOM_ID]).toBe(before.rooms[ROOM_ID]);
    expect(after.room).toBe(before.room);
    // An event of an older message (a new `failedFor`) does not lower it.
    const again = reduce(after, {
      type: "event",
      event: appended(message(2, { roomId: OTHER })),
    });
    expect(again.rooms[OTHER]?.lastSeq).toBe(6);
  });

  test("member, activity and room events of another room are dropped", () => {
    const before = twoRooms();
    const after = run(
      before,
      { type: "event", event: memberChanged(member("x", { roomId: OTHER })) },
      { type: "event", event: activityEvent(activity("x", "text", { roomId: OTHER })) },
      { type: "event", event: roomEvent(9, OTHER) },
    );
    expect(after).toBe(before);
  });

  test("message://appended of the active room raises its lastSeq too", () => {
    const after = reduce(twoRooms(), { type: "event", event: appended(message(4)) });
    expect(after.rooms[ROOM_ID]?.lastSeq).toBe(4);
    expect(after.room?.messages.map((item) => item.seq)).toEqual([1, 2, 3, 4]);
  });
});

describe("the unread count comes from the core", () => {
  test("a read of the rooms gives readSeq, so the count survives a reload", () => {
    const state = reduce(initialState, {
      type: "rooms",
      rooms: [summary({ lastSeq: 9, readSeq: 4 })],
    });
    const room = state.rooms[ROOM_ID];
    expect(room === undefined ? null : room.lastSeq - room.readSeq).toBe(5);
  });

  test("an older summary of a read does not lower lastSeq or readSeq", () => {
    let state = run(
      initialState,
      { type: "rooms", rooms: [summary({ lastSeq: 3, readSeq: 3 })] },
      { type: "event", event: appended(message(5, { roomId: ROOM_ID })) },
    );
    // A list that was read before message 5 and before the read seq moved.
    state = reduce(state, { type: "rooms", rooms: [summary({ lastSeq: 2, readSeq: 1 })] });
    expect(state.rooms[ROOM_ID]?.lastSeq).toBe(5);
    expect(state.rooms[ROOM_ID]?.readSeq).toBe(3);
  });

  test("a message of a room that the UI does not know yet counts when its summary comes", () => {
    let state = reduce(initialState, {
      type: "event",
      event: appended(message(4, { roomId: OTHER })),
    });
    expect(state.rooms[OTHER]).toBeUndefined();
    state = reduce(state, { type: "rooms", rooms: [summary({ id: OTHER, lastSeq: 1 })] });
    expect(state.rooms[OTHER]?.lastSeq).toBe(4);
  });
});

describe("the switch of the room", () => {
  test("another room drops the cache and its errors, and shows the room", () => {
    const before = { ...twoRooms(), view: "wizard" as const };
    const after = reduce(before, { type: "select", roomId: OTHER });
    expect(after.activeRoomId).toBe(OTHER);
    expect(after.room).toBeNull();
    expect(after.view).toBe("room");
    expect(after.rooms).toBe(before.rooms);
  });

  test("the active room keeps its cache and only shows the room", () => {
    const before = { ...twoRooms(), view: "wizard" as const };
    const after = reduce(before, { type: "select", roomId: ROOM_ID });
    expect(after.room).toBe(before.room);
    expect(after.view).toBe("room");
    const shown = twoRooms();
    expect(reduce(shown, { type: "select", roomId: ROOM_ID })).toBe(shown);
  });

  test("events of the old room after the switch change only its summary", () => {
    const state = run(
      twoRooms(),
      { type: "select", roomId: OTHER },
      { type: "event", event: appended(message(4)) },
      { type: "event", event: memberChanged(member("impl", { state: "running" })) },
    );
    expect(state.room).toBeNull();
    expect(state.rooms[ROOM_ID]?.lastSeq).toBe(4);
  });
});

describe("room events", () => {
  test("the snapshot gives the events of its room in id order", () => {
    const state = run(
      initialState,
      { type: "rooms", rooms: [summary()] },
      {
        type: "snapshot",
        snapshot: snapshot(),
        messages: [],
        events: [roomEvent(3).payload, roomEvent(1).payload, roomEvent(2, OTHER).payload],
      },
    );
    expect(state.room?.events.map((item) => item.id)).toEqual([1, 3]);
  });

  test("room://event adds an event in id order with no duplicate", () => {
    const state = run(
      twoRooms(),
      { type: "event", event: roomEvent(5) },
      { type: "event", event: roomEvent(3) },
      { type: "event", event: roomEvent(5, ROOM_ID, { type: "closed" }) },
      { type: "event", event: roomEvent(7) },
    );
    expect(state.room?.events.map((item) => [item.id, item.kind.type])).toEqual([
      [3, "resumed"],
      [5, "closed"],
      [7, "resumed"],
    ]);
  });

  test("a room event before the snapshot changes nothing", () => {
    const before = reduce(initialState, { type: "rooms", rooms: [summary()] });
    expect(reduce(before, { type: "event", event: roomEvent(1) })).toBe(before);
  });

  test("an older page goes before the first event, with no duplicate and no event of another room (#260)", () => {
    // Messages 1 to 3; the events have `atSeq` equal to their id.
    const page = run(twoRooms(), {
      type: "snapshot",
      snapshot: snapshot(),
      messages: messages(1, 3),
      events: [roomEvent(5).payload, roomEvent(6).payload],
      eventsFromStart: false,
    });
    expect(page.room?.eventsFromStart).toBe(false);
    expect(eventsMissing(defined(page.room))).toBe(true);
    const older = reduce(page, {
      type: "olderEvents",
      roomId: ROOM_ID,
      events: [
        roomEvent(2).payload,
        roomEvent(3, OTHER).payload,
        roomEvent(4).payload,
        roomEvent(5).payload,
      ],
      fromStart: false,
    });
    expect(older.room?.events.map((item) => item.id)).toEqual([2, 4, 5, 6]);
    expect(eventsMissing(defined(older.room))).toBe(true);
    const start = reduce(older, {
      type: "olderEvents",
      roomId: ROOM_ID,
      events: [roomEvent(1).payload],
      fromStart: true,
    });
    expect(start.room?.events.map((item) => item.id)).toEqual([1, 2, 4, 5, 6]);
    expect(start.room?.eventsFromStart).toBe(true);
    expect(eventsMissing(defined(start.room))).toBe(false);
    // A page of another room changes nothing.
    expect(reduce(older, { type: "olderEvents", roomId: OTHER, events: [], fromStart: true })).toBe(
      older,
    );
  });

  test("no room event is missing once the first cached event comes before the first message", () => {
    const state = run(twoRooms(), {
      type: "snapshot",
      snapshot: snapshot(),
      messages: messages(3, 5),
      // `atSeq` 1 is before message 2, the one before the first cached message.
      events: [roomEvent(1).payload, roomEvent(4).payload],
      eventsFromStart: false,
    });
    expect(eventsMissing(defined(state.room))).toBe(false);
    // A snapshot with no `eventsFromStart` holds each event of the room.
    expect(twoRooms().room?.eventsFromStart).toBe(true);
  });
});

describe("the view", () => {
  test("the first list with no room opens the wizard; a list with rooms shows the room", () => {
    expect(reduce(initialState, { type: "rooms", rooms: [] }).view).toBe("wizard");
    expect(reduce(initialState, { type: "rooms", rooms: [summary()] }).view).toBe("room");
  });

  test("a later empty list does not open the wizard", () => {
    const state = run(
      initialState,
      { type: "rooms", rooms: [summary()] },
      {
        type: "rooms",
        rooms: [],
      },
    );
    expect(state.view).toBe("room");
  });

  test("a room that appears while no room shows replaces the wizard of the empty list", () => {
    const state = run(
      initialState,
      { type: "rooms", rooms: [] },
      { type: "event", event: roomChanged(summary()) },
    );
    expect(state.activeRoomId).toBe(ROOM_ID);
    expect(state.view).toBe("room");
  });

  test("the action view changes only the view; templates set the list and clear the error", () => {
    const state = reduce(initialState, { type: "view", view: "wizard" });
    expect(state.view).toBe("wizard");
    expect(reduce(state, { type: "view", view: "wizard" })).toBe(state);
    const failed = reduce(state, {
      type: "readFailed",
      read: "templates",
      error: new CoreError("database", "locked"),
    });
    const templates = [{ id: "t", name: "T", agentCount: 1, brief: "" }];
    const next = reduce(failed, { type: "templates", templates });
    expect(next.templates).toEqual(templates);
    expect(next.readErrors.templates).toBeNull();
  });
});
