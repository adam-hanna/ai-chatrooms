// @vitest-environment node
// The M4 parts of the reducer (docs/design-m4.md, sections 8.3 and 14): the
// event `room://deleted` and the values of the settings groups.

import { describe, expect, test } from "vitest";
import { CoreError } from "../core/errors";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import { DATA_INFO, NOTIFICATION_SETTINGS, PROVIDER_SETTINGS } from "./fakeCore";
import { type Action, initialState, reduce, SETTINGS_READS, type UiState } from "./reducer";
import {
  approval,
  approvalChanged,
  member,
  messages,
  ROOM_ID,
  roomDeleted,
  snapshot,
  summary,
  turns,
} from "./testing";

const OTHER_ID = "room-2";

function run(state: UiState, ...actions: Action[]): UiState {
  return actions.reduce(reduce, state);
}

/** Two rooms; the room `ROOM_ID` shows with its messages, members, requests and a transcript. */
function twoRooms(): UiState {
  return run(
    initialState,
    {
      type: "rooms",
      rooms: [summary({ lastSeq: 3 }), summary({ id: OTHER_ID, name: "Other", lastSeq: 1 })],
    },
    { type: "snapshot", snapshot: snapshot(), messages: messages(1, 3), events: [] },
    { type: "event", event: approvalChanged(approval("a")) },
    { type: "event", event: approvalChanged(approval("b", { roomId: OTHER_ID })) },
    { type: "openTranscript", memberId: "impl" },
    { type: "transcript", memberId: "impl", turns: turns(1, 2), fromStart: true, older: false },
  );
}

describe("room://deleted", () => {
  test("the active room goes with its cache, and the next room shows", () => {
    const before = twoRooms();
    expect(before.activeRoomId).toBe(ROOM_ID);
    expect(before.room).not.toBeNull();
    expect(before.transcript).not.toBeNull();
    const state = reduce(before, { type: "event", event: roomDeleted(ROOM_ID) });
    expect(Object.keys(state.rooms)).toEqual([OTHER_ID]);
    expect(state.lastSeqs[ROOM_ID]).toBeUndefined();
    expect(state.approvals.map((item) => item.id)).toEqual(["b"]);
    expect(state.activeRoomId).toBe(OTHER_ID);
    expect(state.room).toBeNull();
    expect(state.transcript).toBeNull();
    expect(state.view).toBe("room");
  });

  test("another room goes, and the active room stays as it is", () => {
    const before = twoRooms();
    const state = reduce(before, { type: "event", event: roomDeleted(OTHER_ID) });
    expect(Object.keys(state.rooms)).toEqual([ROOM_ID]);
    expect(state.lastSeqs[OTHER_ID]).toBeUndefined();
    expect(state.approvals.map((item) => item.id)).toEqual(["a"]);
    expect(state.activeRoomId).toBe(ROOM_ID);
    expect(state.room).toBe(before.room);
    expect(state.transcript).toBe(before.transcript);
  });

  test("the last room goes: the New room wizard opens", () => {
    const one = run(
      initialState,
      { type: "rooms", rooms: [summary()] },
      { type: "snapshot", snapshot: snapshot([member("impl")]), messages: [], events: [] },
    );
    const state = reduce(one, { type: "event", event: roomDeleted(ROOM_ID) });
    expect(state.rooms).toEqual({});
    expect(state.activeRoomId).toBeNull();
    expect(state.room).toBeNull();
    expect(state.view).toBe("wizard");
  });

  test("on the settings page the page stays when the last room goes", () => {
    const one = run(
      initialState,
      { type: "rooms", rooms: [summary()] },
      { type: "view", view: "settings" },
    );
    const state = reduce(one, { type: "event", event: roomDeleted(ROOM_ID) });
    expect(state.activeRoomId).toBeNull();
    expect(state.view).toBe("settings");
  });

  test("the read errors of the deleted active room go", () => {
    const failed = run(twoRooms(), {
      type: "readFailed",
      read: "messages",
      error: new CoreError("internal", "gap"),
    });
    const state = reduce(failed, { type: "event", event: roomDeleted(ROOM_ID) });
    expect(state.readErrors.messages).toBeNull();
  });

  test("an unknown room changes nothing", () => {
    const before = twoRooms();
    expect(reduce(before, { type: "event", event: roomDeleted("room-9") })).toBe(before);
  });
});

describe("the M4 settings values", () => {
  test("each value is null until its read, and a read sets it", () => {
    for (const read of SETTINGS_READS) {
      expect(initialState[read]).toBeNull();
      expect(initialState.settingsErrors[read]).toBeNull();
    }
    const state = run(
      initialState,
      { type: "settingsValue", value: { read: "providerSettings", value: PROVIDER_SETTINGS } },
      { type: "settingsValue", value: { read: "roomDefaults", value: DEFAULT_ROOM_SETTINGS } },
      {
        type: "settingsValue",
        value: { read: "notificationSettings", value: NOTIFICATION_SETTINGS },
      },
      { type: "settingsValue", value: { read: "dataInfo", value: DATA_INFO } },
    );
    expect(state.providerSettings).toEqual(PROVIDER_SETTINGS);
    expect(state.roomDefaults).toEqual(DEFAULT_ROOM_SETTINGS);
    expect(state.notificationSettings).toEqual(NOTIFICATION_SETTINGS);
    expect(state.dataInfo).toEqual(DATA_INFO);
  });

  test("a failed read keeps the value, and the next value clears the error", () => {
    const error = new CoreError("unavailable", "not built");
    const state = run(
      initialState,
      { type: "settingsValue", value: { read: "dataInfo", value: DATA_INFO } },
      { type: "settingsError", read: "dataInfo", error },
    );
    expect(state.dataInfo).toEqual(DATA_INFO);
    expect(state.settingsErrors.dataInfo).toBe(error);
    // The reads of M1 to M3 do not see it.
    expect(Object.values(state.readErrors).every((item) => item === null)).toBe(true);
    const next = reduce(state, {
      type: "settingsValue",
      value: { read: "dataInfo", value: { ...DATA_INFO, databaseBytes: 1 } },
    });
    expect(next.settingsErrors.dataInfo).toBeNull();
    expect(next.dataInfo?.databaseBytes).toBe(1);
  });
});
