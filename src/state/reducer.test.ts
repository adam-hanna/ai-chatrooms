// @vitest-environment node
// The reducer is pure: these tests need no DOM.

import { describe, expect, test } from "vitest";
import type { ActivityKind } from "../bindings/ActivityKind";
import { CoreError } from "../core/errors";
import {
  ACTIVITY_TEXT_LIMIT,
  ACTIVITY_TEXT_SOURCE,
  type Action,
  initialState,
  type ReadName,
  reduce,
  type UiState,
} from "./reducer";
import {
  activity,
  activityEvent,
  appended,
  HUMAN,
  member,
  memberChanged,
  message,
  messages,
  provider,
  providersChanged,
  ROOM_ID,
  roomChanged,
  snapshot,
  summary,
} from "./testing";

function run(state: UiState, ...actions: Action[]): UiState {
  return actions.reduce(reduce, state);
}

/** The state after `list_rooms` and the snapshot of the room with `list` as its messages. */
function loaded(list = messages(1, 3)): UiState {
  return run(
    initialState,
    { type: "rooms", rooms: [summary()] },
    { type: "snapshot", snapshot: snapshot(), messages: list },
  );
}

function seqs(state: UiState): number[] {
  return state.room?.messages.map((item) => item.seq) ?? [];
}

describe("core, providers and rooms", () => {
  test("the core starts in `starting` and the action `core` sets its state", () => {
    expect(initialState.core).toEqual({ state: "starting" });
    const info = { name: "App", version: "1.0.0", schemaVersion: 2 };
    expect(reduce(initialState, { type: "core", core: { state: "ready", info } }).core).toEqual({
      state: "ready",
      info,
    });
    const error = new CoreError("startup", "disk full");
    expect(reduce(initialState, { type: "core", core: { state: "failed", error } }).core).toEqual({
      state: "failed",
      error,
    });
  });

  test("core://ready sets the core ready", () => {
    const info = { name: "App", version: "1.0.0", schemaVersion: 2 };
    const state = reduce(initialState, {
      type: "event",
      event: { name: "core://ready", payload: info },
    });
    expect(state.core).toEqual({ state: "ready", info });
  });

  test("the providers come from the read and from providers://changed", () => {
    const first = reduce(initialState, { type: "providers", providers: [provider("a")] });
    expect(first.providers).toEqual([provider("a")]);
    const second = reduce(first, { type: "event", event: providersChanged([provider("b")]) });
    expect(second.providers).toEqual([provider("b")]);
  });

  test("list_rooms makes the first room active and marks the rooms loaded", () => {
    const state = reduce(initialState, {
      type: "rooms",
      rooms: [summary(), summary({ id: "room-2" })],
    });
    expect(state.roomsLoaded).toBe(true);
    expect(state.activeRoomId).toBe(ROOM_ID);
    expect(Object.keys(state.rooms)).toEqual([ROOM_ID, "room-2"]);
    expect(state.room).toBeNull();
  });

  test("list_rooms with no room leaves no active room", () => {
    const state = reduce(initialState, { type: "rooms", rooms: [] });
    expect(state.roomsLoaded).toBe(true);
    expect(state.activeRoomId).toBeNull();
  });

  test("list_rooms again keeps the active room and its cache", () => {
    const before = loaded();
    const after = reduce(before, { type: "rooms", rooms: [summary({ id: "room-0" }), summary()] });
    expect(after.activeRoomId).toBe(ROOM_ID);
    expect(after.room).toBe(before.room);
  });

  test("room://changed replaces the summary of the room", () => {
    const state = reduce(loaded(), {
      type: "event",
      event: roomChanged(summary({ state: "paused" })),
    });
    expect(state.rooms[ROOM_ID]?.state).toBe("paused");
    expect(state.activeRoomId).toBe(ROOM_ID);
  });

  test("room://changed for a new room makes it active when the UI shows no room", () => {
    const empty = reduce(initialState, { type: "rooms", rooms: [] });
    const state = reduce(empty, { type: "event", event: roomChanged(summary()) });
    expect(state.activeRoomId).toBe(ROOM_ID);
    expect(state.room).toBeNull();
  });

  test("room://changed before list_rooms does not choose the active room", () => {
    const state = reduce(initialState, { type: "event", event: roomChanged(summary()) });
    expect(state.activeRoomId).toBeNull();
    expect(state.rooms[ROOM_ID]).toEqual(summary());
  });
});

describe("snapshot", () => {
  test("a snapshot sets the room, its members and its messages", () => {
    const state = loaded(messages(1, 3));
    expect(state.activeRoomId).toBe(ROOM_ID);
    expect(state.rooms[ROOM_ID]).toEqual(summary());
    expect(state.room?.members).toEqual({ human: HUMAN, impl: member("impl") });
    expect(seqs(state)).toEqual([1, 2, 3]);
    expect(state.room?.stale).toBe(false);
    expect(state.room?.activity).toEqual({});
  });

  test("a snapshot with no list_rooms before it sets the active room (create_room)", () => {
    const state = reduce(initialState, { type: "snapshot", snapshot: snapshot(), messages: [] });
    expect(state.activeRoomId).toBe(ROOM_ID);
    expect(state.room?.messages).toEqual([]);
  });

  test("the last seq comes from the messages, not from RoomSummary.lastSeq", () => {
    // `lastSeq` is the value at the time of the read. No event keeps it current.
    const state = reduce(initialState, {
      type: "snapshot",
      snapshot: { room: summary({ lastSeq: 10 }), members: [HUMAN] },
      messages: messages(1, 3),
    });
    expect(state.room?.stale).toBe(false);
    expect(seqs(reduce(state, { type: "event", event: appended(message(4)) }))).toEqual([
      1, 2, 3, 4,
    ]);
  });

  test("a snapshot sorts the messages and removes duplicates", () => {
    const state = loaded([message(3), message(1), message(2), message(2, { body: "new" })]);
    expect(seqs(state)).toEqual([1, 2, 3]);
    expect(state.room?.messages[1]?.body).toBe("new");
  });

  test("a snapshot with a gap keeps the newest run with no gap", () => {
    const state = loaded([message(1), message(4), message(5)]);
    expect(seqs(state)).toEqual([4, 5]);
    expect(state.room?.stale).toBe(false);
  });

  test("a second snapshot keeps the older cached messages from keepOlderFrom that join its page", () => {
    const state = reduce(loaded(messages(1, 5)), {
      type: "snapshot",
      snapshot: snapshot(),
      messages: [message(4, { failedFor: ["impl"] }), message(5), message(6)],
      keepOlderFrom: 1,
    });
    expect(seqs(state)).toEqual([1, 2, 3, 4, 5, 6]);
    expect(state.room?.messages[3]?.failedFor).toEqual(["impl"]);
  });

  test("with no keepOlderFrom a second snapshot keeps no older message", () => {
    const state = reduce(loaded(messages(1, 5)), {
      type: "snapshot",
      snapshot: snapshot(),
      messages: messages(4, 6),
    });
    expect(seqs(state)).toEqual([4, 5, 6]);
  });

  test("keepOlderFrom keeps only the messages from it", () => {
    const state = reduce(loaded(messages(1, 5)), {
      type: "snapshot",
      snapshot: snapshot(),
      messages: messages(4, 6),
      keepOlderFrom: 2,
    });
    expect(seqs(state)).toEqual([2, 3, 4, 5, 6]);
  });

  test("a second snapshot whose page does not join the cache drops the older messages", () => {
    const state = reduce(loaded(messages(1, 3)), {
      type: "snapshot",
      snapshot: snapshot(),
      messages: messages(6, 8),
      keepOlderFrom: 1,
    });
    expect(seqs(state)).toEqual([6, 7, 8]);
  });

  test("a refresh replaces cached messages with the same seq and adds none", () => {
    const state = reduce(loaded(messages(1, 3)), {
      type: "refresh",
      roomId: ROOM_ID,
      messages: [message(2, { failedFor: ["impl"] }), message(9)],
    });
    expect(seqs(state)).toEqual([1, 2, 3]);
    expect(state.room?.messages[1]?.failedFor).toEqual(["impl"]);
    const same = loaded(messages(1, 2));
    expect(reduce(same, { type: "refresh", roomId: "room-2", messages: messages(1, 2) })).toBe(
      same,
    );
  });

  test("a second snapshot after a gap keeps only the new run", () => {
    const state = reduce(loaded(messages(1, 3)), {
      type: "snapshot",
      snapshot: snapshot(),
      messages: messages(7, 9),
    });
    expect(seqs(state)).toEqual([7, 8, 9]);
    expect(state.room?.stale).toBe(false);
  });

  test("a second snapshot of the same room keeps the activity of its members", () => {
    let state = reduce(loaded(), {
      type: "event",
      event: activityEvent(activity("impl", "text", { text: "hi" })),
    });
    state = reduce(state, { type: "snapshot", snapshot: snapshot(), messages: messages(1, 3) });
    expect(state.room?.activity.impl?.text).toBe("hi");
  });
});

describe("message://appended", () => {
  test("in order, each message is appended", () => {
    const state = run(
      loaded(messages(1, 3)),
      { type: "event", event: appended(message(4)) },
      { type: "event", event: appended(message(5)) },
    );
    expect(seqs(state)).toEqual([1, 2, 3, 4, 5]);
    expect(state.room?.stale).toBe(false);
  });

  test("the first message of an empty room is appended", () => {
    const state = reduce(loaded([]), { type: "event", event: appended(message(1)) });
    expect(seqs(state)).toEqual([1]);
  });

  test("a message after a gap sets `stale` and is not kept", () => {
    const state = reduce(loaded(messages(1, 3)), { type: "event", event: appended(message(5)) });
    expect(state.room?.stale).toBe(true);
    expect(seqs(state)).toEqual([1, 2, 3]);
  });

  test("a gap in an empty room sets `stale`", () => {
    const state = reduce(loaded([]), { type: "event", event: appended(message(2)) });
    expect(state.room?.stale).toBe(true);
    expect(seqs(state)).toEqual([]);
  });

  test("an event for a seq that exists replaces that message", () => {
    const failed = message(2, { failedFor: ["impl"] });
    const state = reduce(loaded(messages(1, 3)), { type: "event", event: appended(failed) });
    expect(seqs(state)).toEqual([1, 2, 3]);
    expect(state.room?.messages[1]).toEqual(failed);
  });

  test("a duplicate event changes nothing", () => {
    const before = loaded(messages(1, 3));
    const after = run(
      before,
      { type: "event", event: appended(message(3)) },
      { type: "event", event: appended(message(3)) },
    );
    expect(after.room?.messages).toEqual(before.room?.messages);
  });

  test("an event older than the cache is ignored", () => {
    const before = run(
      initialState,
      { type: "rooms", rooms: [summary({ lastSeq: 6 })] },
      { type: "snapshot", snapshot: snapshot(), messages: messages(5, 6) },
      { type: "event", event: appended(message(6)) },
    );
    expect(before.lastSeqs).toEqual({ [ROOM_ID]: 6 });
    const after = reduce(before, { type: "event", event: appended(message(2)) });
    expect(after).toBe(before);
  });

  test("events out of order: the gap sets `stale`, the later event in order is appended", () => {
    const state = run(
      loaded(messages(1, 3)),
      { type: "event", event: appended(message(5)) },
      { type: "event", event: appended(message(4)) },
    );
    expect(seqs(state)).toEqual([1, 2, 3, 4]);
    expect(state.room?.stale).toBe(true);
  });

  test("a message of another room changes only the last seq of that room", () => {
    const before = loaded();
    const after = reduce(before, {
      type: "event",
      event: appended(message(4, { roomId: "room-2" })),
    });
    expect(after.room).toBe(before.room);
    expect(after.rooms).toBe(before.rooms);
    expect(after.lastSeqs).toEqual({ "room-2": 4 });
  });
});

describe("merge of a read after a gap", () => {
  test("the merge clears `stale` and gives a list with no gap and no duplicate", () => {
    const stale = reduce(loaded(messages(1, 3)), { type: "event", event: appended(message(6)) });
    expect(stale.room?.stale).toBe(true);
    const state = reduce(stale, {
      type: "messages",
      roomId: ROOM_ID,
      messages: messages(3, 6),
      complete: true,
    });
    expect(seqs(state)).toEqual([1, 2, 3, 4, 5, 6]);
    expect(state.room?.stale).toBe(false);
  });

  test("the read replaces a cached message with the same seq", () => {
    const stale = reduce(loaded(messages(1, 3)), { type: "event", event: appended(message(5)) });
    const newer = message(3, { failedFor: ["impl"] });
    const state = reduce(stale, {
      type: "messages",
      roomId: ROOM_ID,
      messages: [newer, message(4), message(5)],
      complete: true,
    });
    expect(state.room?.messages[2]).toEqual(newer);
    expect(seqs(state)).toEqual([1, 2, 3, 4, 5]);
  });

  test("a read that still has a gap keeps `stale` and the list with no gap", () => {
    const stale = reduce(loaded(messages(1, 3)), { type: "event", event: appended(message(9)) });
    const state = reduce(stale, {
      type: "messages",
      roomId: ROOM_ID,
      messages: [message(4), message(5), message(9)],
      complete: true,
    });
    expect(seqs(state)).toEqual([1, 2, 3, 4, 5]);
    expect(state.room?.stale).toBe(true);
  });

  test("a page that is not the last keeps `stale` until the last page", () => {
    const stale = reduce(loaded(messages(1, 2)), { type: "event", event: appended(message(9)) });
    const first = reduce(stale, {
      type: "messages",
      roomId: ROOM_ID,
      messages: messages(3, 5),
      complete: false,
    });
    expect(seqs(first)).toEqual([1, 2, 3, 4, 5]);
    expect(first.room?.stale).toBe(true);
    const last = reduce(first, {
      type: "messages",
      roomId: ROOM_ID,
      messages: messages(6, 9),
      complete: true,
    });
    expect(seqs(last)).toEqual(messages(1, 9).map((item) => item.seq));
    expect(last.room?.stale).toBe(false);
  });

  test("an empty read clears `stale`", () => {
    const stale = reduce(loaded(messages(1, 3)), { type: "event", event: appended(message(5)) });
    const state = reduce(stale, {
      type: "messages",
      roomId: ROOM_ID,
      messages: [],
      complete: true,
    });
    expect(seqs(state)).toEqual([1, 2, 3]);
    expect(state.room?.stale).toBe(false);
  });

  test("a read into an empty cache", () => {
    const stale = reduce(loaded([]), { type: "event", event: appended(message(3)) });
    const state = reduce(stale, {
      type: "messages",
      roomId: ROOM_ID,
      messages: messages(1, 3),
      complete: true,
    });
    expect(seqs(state)).toEqual([1, 2, 3]);
    expect(state.room?.stale).toBe(false);
  });

  test("a read of another room or with no room changes nothing", () => {
    const before = loaded();
    expect(
      reduce(before, {
        type: "messages",
        roomId: "room-2",
        messages: messages(4, 5),
        complete: true,
      }),
    ).toBe(before);
    expect(
      reduce(initialState, {
        type: "messages",
        roomId: ROOM_ID,
        messages: messages(1, 2),
        complete: true,
      }),
    ).toBe(initialState);
  });

  test("a held event after the read is merged with no duplicate", () => {
    const stale = reduce(loaded(messages(1, 2)), { type: "event", event: appended(message(4)) });
    const state = run(
      stale,
      { type: "messages", roomId: ROOM_ID, messages: messages(3, 5), complete: true },
      { type: "event", event: appended(message(4)) },
      { type: "event", event: appended(message(5)) },
      { type: "event", event: appended(message(6)) },
    );
    expect(seqs(state)).toEqual([1, 2, 3, 4, 5, 6]);
    expect(state.room?.stale).toBe(false);
  });
});

describe("older messages", () => {
  test("a page that joins the first cached message goes before it", () => {
    const state = reduce(loaded(messages(4, 6)), {
      type: "older",
      roomId: ROOM_ID,
      messages: messages(1, 3),
    });
    expect(seqs(state)).toEqual([1, 2, 3, 4, 5, 6]);
  });

  test("only the run that joins goes before the cache; a newer or a cached seq changes nothing", () => {
    const state = reduce(loaded(messages(5, 6)), {
      type: "older",
      roomId: ROOM_ID,
      messages: [message(1), message(3), message(4), message(5, { body: "old" }), message(9)],
    });
    expect(seqs(state)).toEqual([3, 4, 5, 6]);
    expect(state.room?.messages[2]?.body).toBe("message 5");
  });

  test("a page that does not join, of another room, or with no cache changes nothing", () => {
    const before = loaded(messages(5, 6));
    expect(reduce(before, { type: "older", roomId: ROOM_ID, messages: messages(1, 3) })).toBe(
      before,
    );
    expect(reduce(before, { type: "older", roomId: "room-2", messages: messages(1, 4) })).toBe(
      before,
    );
    const empty = loaded([]);
    expect(reduce(empty, { type: "older", roomId: ROOM_ID, messages: messages(1, 2) })).toBe(empty);
  });

  test("an older page does not change stale", () => {
    const stale = reduce(loaded(messages(4, 6)), { type: "event", event: appended(message(9)) });
    const state = reduce(stale, { type: "older", roomId: ROOM_ID, messages: messages(1, 3) });
    expect(seqs(state)).toEqual([1, 2, 3, 4, 5, 6]);
    expect(state.room?.stale).toBe(true);
  });
});

test("core://resync changes no state: the controller reads again", () => {
  const before = loaded();
  expect(
    reduce(before, { type: "event", event: { name: "core://resync", payload: { lost: 3 } } }),
  ).toBe(before);
});

describe("member://changed", () => {
  test("replaces the member", () => {
    const changed = member("impl", { state: "running", pendingDeliveries: 2 });
    const state = reduce(loaded(), { type: "event", event: memberChanged(changed) });
    expect(state.room?.members.impl).toEqual(changed);
    expect(state.room?.members.human).toEqual(HUMAN);
  });

  test("adds a member that the cache does not have, after the others", () => {
    const state = reduce(loaded(), { type: "event", event: memberChanged(member("rev")) });
    expect(Object.keys(state.room?.members ?? {})).toEqual(["human", "impl", "rev"]);
  });

  test("a member of another room is ignored", () => {
    const before = loaded();
    const after = reduce(before, {
      type: "event",
      event: memberChanged(member("x", { roomId: "room-2" })),
    });
    expect(after).toBe(before);
  });
});

describe("member://activity", () => {
  test("text is appended and updates only that member", () => {
    let state = loaded();
    state = run(
      state,
      { type: "event", event: activityEvent(activity("impl", "turn_started")) },
      { type: "event", event: activityEvent(activity("impl", "text", { text: "Hello" })) },
      { type: "event", event: activityEvent(activity("impl", "text", { text: " world" })) },
      // #493: it repeats the text for the view "Agents".
      {
        type: "event",
        event: activityEvent(activity("impl", "text", { text: "Hello world", whole: true })),
      },
    );
    expect(state.room?.activity).toEqual({
      impl: { turnId: "turn-1", text: "Hello world", tool: null },
    });
    expect(state.room?.members).toEqual(loaded().room?.members);
  });

  test("turn_started clears the text and the tool of that member only", () => {
    const state = run(
      loaded(),
      { type: "event", event: activityEvent(activity("impl", "text", { text: "old" })) },
      { type: "event", event: activityEvent(activity("impl", "tool_call", { tool: "send" })) },
      {
        type: "event",
        event: activityEvent(activity("rev", "text", { text: "other", turnId: "turn-9" })),
      },
      {
        type: "event",
        event: activityEvent(activity("impl", "turn_started", { turnId: "turn-2" })),
      },
    );
    expect(state.room?.activity.impl).toEqual({ turnId: "turn-2", text: "", tool: null });
    expect(state.room?.activity.rev).toEqual({ turnId: "turn-9", text: "other", tool: null });
  });

  test("a tool call sets the tool, and its result and the end of the turn clear it", () => {
    const called = run(loaded(), {
      type: "event",
      event: activityEvent(activity("impl", "tool_call", { tool: "mcp__room__send" })),
    });
    expect(called.room?.activity.impl?.tool).toBe("mcp__room__send");
    const result = reduce(called, {
      type: "event",
      event: activityEvent(activity("impl", "tool_result", { tool: "mcp__room__send", ok: true })),
    });
    expect(result.room?.activity.impl?.tool).toBeNull();
    const ended = run(
      called,
      { type: "event", event: activityEvent(activity("impl", "text", { text: "done" })) },
      {
        type: "event",
        event: activityEvent(activity("impl", "turn_completed", { stop: "completed" })),
      },
    );
    expect(ended.room?.activity.impl).toEqual({ turnId: "turn-1", text: "done", tool: null });
  });

  test("an error adds its text on a new line", () => {
    const state = run(
      loaded(),
      { type: "event", event: activityEvent(activity("impl", "text", { text: "work" })) },
      { type: "event", event: activityEvent(activity("impl", "error", { text: "rate limit" })) },
    );
    expect(state.room?.activity.impl?.text).toBe("work\nrate limit");
  });

  test("an error from the core shows each home directory as ~, the text of the agent does not change (issue #147)", () => {
    const state = run(
      loaded(),
      { type: "event", event: activityEvent(activity("impl", "turn_started")) },
      {
        type: "event",
        event: activityEvent(activity("impl", "text", { text: "I read /Users/someone/notes" })),
      },
      {
        type: "event",
        event: activityEvent(
          activity("impl", "error", {
            text: "EACCES: permission denied, open '/Users/someone/.config/x'",
          }),
        ),
      },
    );
    expect(state.room?.activity.impl?.text).toBe(
      "I read /Users/someone/notes\nEACCES: permission denied, open '~/.config/x'",
    );
  });

  test("each activity kind that keeps a text of the core keeps it with ~ (issue #147)", () => {
    const home = "at /Users/someone/x";
    for (const kind of Object.keys(ACTIVITY_TEXT_SOURCE) as ActivityKind[]) {
      const state = run(
        loaded(),
        { type: "event", event: activityEvent(activity("impl", "turn_started")) },
        { type: "event", event: activityEvent(activity("impl", kind, { text: home })) },
      );
      const text = state.room?.activity.impl?.text ?? "";
      // Only the text of the agent can keep the home directory.
      expect(text.includes("someone"), kind).toBe(ACTIVITY_TEXT_SOURCE[kind] === "agent");
      if (ACTIVITY_TEXT_SOURCE[kind] === "core") {
        expect(text, kind).toBe("at ~/x");
      }
    }
  });

  test("an event of a new turn with no turn_started starts the text again", () => {
    const state = run(
      loaded(),
      { type: "event", event: activityEvent(activity("impl", "text", { text: "old" })) },
      {
        type: "event",
        event: activityEvent(activity("impl", "text", { text: "new", turnId: "turn-2" })),
      },
    );
    expect(state.room?.activity.impl).toEqual({ turnId: "turn-2", text: "new", tool: null });
  });

  test("the text keeps only the newest characters", () => {
    const long = "a".repeat(ACTIVITY_TEXT_LIMIT);
    const state = run(
      loaded(),
      { type: "event", event: activityEvent(activity("impl", "text", { text: long })) },
      { type: "event", event: activityEvent(activity("impl", "text", { text: "END" })) },
    );
    const text = state.room?.activity.impl?.text ?? "";
    expect(text.length).toBe(ACTIVITY_TEXT_LIMIT);
    expect(text.endsWith("END")).toBe(true);
  });

  test("an error text also keeps only the newest characters (issue #168)", () => {
    const long = "a".repeat(ACTIVITY_TEXT_LIMIT);
    const state = run(
      loaded(),
      { type: "event", event: activityEvent(activity("impl", "text", { text: long })) },
      { type: "event", event: activityEvent(activity("impl", "error", { text: "END" })) },
    );
    const text = state.room?.activity.impl?.text ?? "";
    expect(text.length).toBe(ACTIVITY_TEXT_LIMIT);
    expect(text.endsWith("a\nEND")).toBe(true);
    // An error text longer than the limit alone is cut too.
    const alone = run(
      loaded(),
      { type: "event", event: activityEvent(activity("impl", "turn_started")) },
      {
        type: "event",
        event: activityEvent(activity("impl", "error", { text: `${long}TAIL` })),
      },
    );
    const aloneText = alone.room?.activity.impl?.text ?? "";
    expect(aloneText.length).toBe(ACTIVITY_TEXT_LIMIT);
    expect(aloneText.endsWith("TAIL")).toBe(true);
  });

  test("activity of another room is ignored", () => {
    const before = loaded();
    const after = reduce(before, {
      type: "event",
      event: activityEvent(activity("impl", "text", { text: "x", roomId: "room-2" })),
    });
    expect(after).toBe(before);
  });
});

describe("events before the first snapshot (listen first, then read)", () => {
  test("room events with no snapshot change nothing in the room, and the snapshot then applies", () => {
    let state = reduce(initialState, { type: "rooms", rooms: [summary()] });
    const before = state;
    state = run(
      state,
      { type: "event", event: appended(message(1)) },
      { type: "event", event: memberChanged(member("impl", { state: "running" })) },
      { type: "event", event: activityEvent(activity("impl", "text", { text: "x" })) },
    );
    // Only the summary changes: `lastSeq` follows the message (docs/design-m2.md, 11.3).
    expect(state.room).toBe(before.room);
    expect(state.rooms[ROOM_ID]).toEqual({ ...summary(), lastSeq: 1 });
    state = reduce(state, { type: "snapshot", snapshot: snapshot(), messages: messages(1, 1) });
    expect(seqs(state)).toEqual([1]);
  });

  test("the events held during the read apply after the snapshot and win", () => {
    const state = run(
      reduce(initialState, { type: "rooms", rooms: [summary()] }),
      { type: "snapshot", snapshot: snapshot(), messages: messages(1, 2) },
      // Held by the hook during the read, given after the snapshot:
      { type: "event", event: appended(message(2)) },
      { type: "event", event: appended(message(3)) },
      { type: "event", event: memberChanged(member("impl", { state: "running" })) },
    );
    expect(seqs(state)).toEqual([1, 2, 3]);
    expect(state.room?.members.impl?.state).toBe("running");
  });

  test("providers and room events before the first read are kept", () => {
    const state = run(
      initialState,
      { type: "event", event: providersChanged([provider("a")]) },
      { type: "event", event: roomChanged(summary()) },
    );
    expect(state.providers).toEqual([provider("a")]);
    expect(state.rooms[ROOM_ID]).toEqual(summary());
  });
});

describe("errors of the reads", () => {
  const error = new CoreError("unavailable", "the hub stopped");

  const successes: [ReadName, Action][] = [
    ["providers", { type: "providers", providers: [] }],
    ["rooms", { type: "rooms", rooms: [] }],
    ["room", { type: "snapshot", snapshot: snapshot(), messages: [] }],
  ];
  test.each(successes)(
    "a failed %s read keeps its error until the read succeeds",
    (read, success) => {
      const failed = reduce(initialState, { type: "readFailed", read, error });
      expect(failed.readErrors[read]).toBe(error);
      expect(reduce(failed, success).readErrors[read]).toBeNull();
    },
  );

  test("a failed messages read keeps `stale`, and a merge clears both", () => {
    const stale = reduce(loaded(messages(1, 2)), { type: "event", event: appended(message(4)) });
    const failed = reduce(stale, { type: "readFailed", read: "messages", error });
    expect(failed.readErrors.messages).toBe(error);
    expect(failed.room?.stale).toBe(true);
    const merged = reduce(failed, {
      type: "messages",
      roomId: ROOM_ID,
      messages: messages(3, 4),
      complete: true,
    });
    expect(merged.readErrors.messages).toBeNull();
    expect(merged.room?.stale).toBe(false);
  });

  test("a new read clears the last error of that read only", () => {
    const failed = run(
      initialState,
      { type: "readFailed", read: "rooms", error },
      { type: "readFailed", read: "providers", error },
    );
    const reading = reduce(failed, { type: "reading", read: "rooms" });
    expect(reading.readErrors.rooms).toBeNull();
    expect(reading.readErrors.providers).toBe(error);
  });
});

test("the reducer does not change its input", () => {
  const before = loaded();
  const copy = structuredClone(before);
  run(
    before,
    { type: "event", event: appended(message(4)) },
    { type: "event", event: appended(message(9)) },
    { type: "event", event: memberChanged(member("impl", { state: "error" })) },
    { type: "event", event: activityEvent(activity("impl", "text", { text: "x" })) },
    { type: "messages", roomId: ROOM_ID, messages: messages(1, 9), complete: true },
  );
  expect(before).toEqual(copy);
});
