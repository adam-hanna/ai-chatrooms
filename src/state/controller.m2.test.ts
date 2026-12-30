// @vitest-environment node
// The controller with several rooms (docs/design-m2.md, section 11.3): the
// switch of the room, the room events with the hold of events, the resync,
// mark_room_read, the wizard and the room calls.

import { afterEach, describe, expect, test, vi } from "vitest";
import type { NewMember } from "../bindings/NewMember";
import type { NewRoom } from "../bindings/NewRoom";
import type { RoomEventView } from "../bindings/RoomEventView";
import { CoreError } from "../core/errors";
import type { CoreEvent } from "../core/events";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import {
  type ControllerOptions,
  type CoreApi,
  type CoreController,
  createCoreController,
  MARK_READ_INTERVAL_MS,
  ROOM_EVENTS_LIMIT,
} from "./controller";
import { FakeCore, INFO } from "./fakeCore";
import { eventsMissing } from "./reducer";
import {
  appended,
  flushPromises,
  HUMAN,
  member,
  message,
  messages,
  provider,
  ROOM_ID,
  roomChanged,
  snapshot,
  summary,
} from "./testing";

const flush = flushPromises;
const OTHER = "room-2";
const OTHER_SUMMARY = summary({ id: OTHER, name: "Other", createdAt: 2 });
const OTHER_SNAPSHOT = {
  room: OTHER_SUMMARY,
  members: [{ ...HUMAN, roomId: OTHER }, member("impl-2", { roomId: OTHER })],
};

const NEW_MEMBER: NewMember = {
  agent: {
    name: "late",
    role: "reviewer",
    about: "",
    provider: "a",
    model: null,
    effort: null,
    prompt: "",
    isModerator: false,
    worktree: false,
    permissionPreset: "full_auto",
    contextPolicy: null,
    compactThreshold: null,
  },
  catchUp: { kind: "none", count: 0 },
  adopt: null,
};

function roomEvent(id: number, roomId = ROOM_ID): RoomEventView {
  return { id, roomId, atSeq: 1, kind: { type: "resumed" }, createdAt: id };
}

function defined<T>(value: T | undefined, what: string): T {
  if (value === undefined) {
    throw new Error(`${what} is missing`);
  }
  return value;
}

function roomEventOf(payload: RoomEventView): CoreEvent {
  return { name: "room://event", payload };
}

/** Starts a controller with two rooms and shows the first one with messages 1 to 3. */
async function started(options: ControllerOptions = {}, manual: boolean = true) {
  const core = new FakeCore();
  if (manual) {
    core.manual("readRoomEvents");
  }
  const controller = createCoreController(core.api, options);
  const stop = controller.start();
  core.listen();
  await flush();
  core.resolve("appInfo", INFO);
  core.resolve("listProviders", [provider("a")]);
  core.resolve("listRooms", [summary({ lastSeq: 3 }), OTHER_SUMMARY]);
  await flush();
  core.resolve("getRoom", snapshot());
  core.resolve("readMessages", messages(1, 3));
  if (manual) {
    core.resolve("readRoomEvents", [roomEvent(1)]);
  }
  await flush();
  return { core, controller, stop };
}

afterEach(() => {
  vi.useRealTimers();
});

describe("the switch of the room", () => {
  test("drops the old cache and reads the new room: get_room, read_messages, read_room_events", async () => {
    const { core, controller } = await started();
    expect(controller.getState().room?.events.map((item) => item.id)).toEqual([1]);
    controller.selectRoom(OTHER);
    expect(controller.getState().room).toBeNull();
    await flush();
    expect(core.calls("getRoom")).toEqual([[OTHER]]);
    expect(core.calls("readMessages")).toEqual([[OTHER, null, null]]);
    expect(core.calls("readRoomEvents")).toEqual([[OTHER, null, null, ROOM_EVENTS_LIMIT]]);
    core.resolve("getRoom", OTHER_SNAPSHOT);
    core.resolve("readMessages", [message(1, { roomId: OTHER })]);
    core.resolve("readRoomEvents", [roomEvent(4, OTHER)]);
    await flush();
    const state = controller.getState();
    expect(state.activeRoomId).toBe(OTHER);
    expect(state.room?.messages.map((item) => [item.roomId, item.seq])).toEqual([[OTHER, 1]]);
    expect(state.room?.events.map((item) => item.id)).toEqual([4]);
    expect(Object.keys(state.room?.members ?? {})).toEqual(["human", "impl-2"]);
  });

  test("holds the events of the new room during its read and applies them after the snapshot", async () => {
    const { core, controller } = await started();
    controller.selectRoom(OTHER);
    await flush();
    // During the read: a new message, a room event and a summary change.
    core.emit(appended(message(2, { roomId: OTHER })));
    core.emit(roomEventOf(roomEvent(5, OTHER)));
    core.emit(roomChanged({ ...OTHER_SUMMARY, state: "paused" }));
    expect(controller.getState().room).toBeNull();
    core.resolve("getRoom", OTHER_SNAPSHOT);
    core.resolve("readMessages", [message(1, { roomId: OTHER })]);
    core.resolve("readRoomEvents", [roomEvent(4, OTHER)]);
    await flush();
    const state = controller.getState();
    expect(state.room?.messages.map((item) => item.seq)).toEqual([1, 2]);
    expect(state.room?.events.map((item) => item.id)).toEqual([4, 5]);
    expect(state.rooms[OTHER]?.state).toBe("paused");
  });

  test("a read of the old room that answers after the switch is dropped", async () => {
    const { core, controller } = await started();
    // A resync reads the first room again; the user switches during the read.
    void controller.resync();
    await flush();
    expect(core.calls("getRoom")).toEqual([[ROOM_ID]]);
    controller.selectRoom(OTHER);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [summary({ lastSeq: 3 }), OTHER_SUMMARY]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", messages(1, 3));
    core.resolve("readRoomEvents", []);
    await flush();
    expect(controller.getState().room).toBeNull();
    // Then the controller reads the new room.
    expect(core.calls("getRoom")).toEqual([[OTHER]]);
    core.resolve("getRoom", OTHER_SNAPSHOT);
    core.resolve("readMessages", []);
    core.resolve("readRoomEvents", []);
    await flush();
    expect(controller.getState().activeRoomId).toBe(OTHER);
    expect(controller.getState().room?.members["impl-2"]).toBeDefined();
  });

  test("a read of the missing messages of the old room is dropped after the switch", async () => {
    const { core, controller } = await started();
    core.emit(appended(message(6)));
    await flush();
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, 3, 200]]);
    controller.selectRoom(OTHER);
    core.resolve("readMessages", messages(4, 6));
    await flush();
    expect(controller.getState().room).toBeNull();
    expect(controller.getState().readErrors.messages).toBeNull();
  });
});

test("a full page of a re-read of the old room that answers after the switch is dropped (the room epoch)", async () => {
  const { core, controller } = await started({ readLimit: 3 });
  core.emit(appended(message(9)));
  await flush();
  expect(core.calls("readMessages")).toEqual([[ROOM_ID, 3, 3]]);
  controller.selectRoom(OTHER);
  await flush();
  // A full page: more pages can follow. It belongs to the old cache.
  core.resolveAt("readMessages", 0, messages(4, 6));
  await flush();
  const state = controller.getState();
  expect(state.readErrors.messages).toBeNull();
  expect(state.room).toBeNull();
  // No second page of the old room: only the read of the new room waits.
  expect(core.calls("readMessages")).toEqual([[OTHER, null, null]]);
});

describe("a resync", () => {
  test("reads each summary and the active room with its events", async () => {
    const { core, controller } = await started();
    core.emit({ name: "core://resync", payload: { lost: 2 } });
    await flush();
    expect(core.calls("listProviders")).toEqual([[false]]);
    expect(core.calls("listRooms")).toEqual([[]]);
    expect(core.calls("getRoom")).toEqual([[ROOM_ID]]);
    expect(core.calls("readRoomEvents")).toEqual([[ROOM_ID, null, null, ROOM_EVENTS_LIMIT]]);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [
      summary({ lastSeq: 4 }),
      { ...OTHER_SUMMARY, lastSeq: 7, needsRouting: 1 },
    ]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", messages(1, 4));
    core.resolve("readRoomEvents", [roomEvent(1), roomEvent(2)]);
    await flush();
    const state = controller.getState();
    expect(state.rooms[OTHER]?.lastSeq).toBe(7);
    expect(state.rooms[OTHER]?.needsRouting).toBe(1);
    expect(state.room?.messages.map((item) => item.seq)).toEqual([1, 2, 3, 4]);
    expect(state.room?.events.map((item) => item.id)).toEqual([1, 2]);
  });

  test("a room event held during the read that the snapshot holds is not added twice", async () => {
    const { core, controller } = await started();
    void controller.resync();
    await flush();
    core.emit(roomEventOf(roomEvent(2)));
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [summary({ lastSeq: 3 })]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", messages(1, 3));
    core.resolve("readRoomEvents", [roomEvent(1), roomEvent(2)]);
    await flush();
    expect(controller.getState().room?.events.map((item) => item.id)).toEqual([1, 2]);
  });
});

describe("mark_room_read", () => {
  test("marks the last cached seq while the room shows, at most once each second", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const { core, controller } = await started({}, false);
    expect(core.answered.markRoomRead).toEqual([[ROOM_ID, 3]]);
    core.emit(appended(message(4)));
    core.emit(appended(message(5)));
    await flush();
    // Too soon: the next call waits for the interval.
    expect(core.answered.markRoomRead).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(MARK_READ_INTERVAL_MS - 1);
    expect(core.answered.markRoomRead).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(core.answered.markRoomRead).toEqual([
      [ROOM_ID, 3],
      [ROOM_ID, 5],
    ]);
    // The core moved readSeq: no new call for the same seq.
    core.emit(roomChanged(summary({ lastSeq: 5, readSeq: 5 })));
    await vi.advanceTimersByTimeAsync(5 * MARK_READ_INTERVAL_MS);
    expect(core.answered.markRoomRead).toHaveLength(2);
    expect(controller.getState().rooms[ROOM_ID]?.readSeq).toBe(5);
  });

  test("no call while the wizard shows or the window is hidden; the room of the call is the active room", async () => {
    let visible = false;
    const { core, controller } = await started({ isVisible: () => visible }, false);
    expect(core.answered.markRoomRead).toBeUndefined();
    visible = true;
    controller.openWizard();
    core.emit(appended(message(4)));
    await flush();
    expect(core.answered.markRoomRead).toBeUndefined();
    controller.closeWizard();
    await flush();
    expect(core.answered.markRoomRead).toEqual([[ROOM_ID, 4]]);
  });

  test("no call for a message that comes while the chat is behind Agents; the call comes when the chat shows", async () => {
    const { core, controller } = await started({ markReadIntervalMs: 0 }, false);
    expect(core.answered.markRoomRead).toEqual([[ROOM_ID, 3]]);
    controller.setChatShown(ROOM_ID, false);
    core.emit(appended(message(4)));
    await flush();
    // A close proposal is a message with a summary.
    core.emit(appended(message(5, { kind: "decision" })));
    core.emit(roomChanged(summary({ lastSeq: 5, readSeq: 3, closeProposal: 5 })));
    await flush();
    // A resync reads the messages again: they are still not read.
    const room = summary({ lastSeq: 5, readSeq: 3, closeProposal: 5 });
    void controller.resync();
    await flush();
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [room, OTHER_SUMMARY]);
    await flush();
    core.resolve("getRoom", { ...snapshot(), room });
    core.resolve("readMessages", messages(1, 5));
    await flush();
    expect(controller.getState().room?.messages).toHaveLength(5);
    expect(core.answered.markRoomRead).toHaveLength(1);
    controller.setChatShown(ROOM_ID, true);
    await flush();
    expect(core.answered.markRoomRead).toEqual([
      [ROOM_ID, 3],
      [ROOM_ID, 5],
    ]);
  });

  test("a call that waits for its interval is dropped when the chat goes behind Agents", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const { core, controller } = await started({}, false);
    core.emit(appended(message(4)));
    await flush();
    controller.setChatShown(ROOM_ID, false);
    await vi.advanceTimersByTimeAsync(5 * MARK_READ_INTERVAL_MS);
    expect(core.answered.markRoomRead).toEqual([[ROOM_ID, 3]]);
    controller.setChatShown(ROOM_ID, true);
    expect(core.answered.markRoomRead).toEqual([
      [ROOM_ID, 3],
      [ROOM_ID, 4],
    ]);
  });

  test("the chat of a hidden window marks nothing when it shows", async () => {
    let visible = true;
    const { core, controller } = await started(
      { markReadIntervalMs: 0, isVisible: () => visible },
      false,
    );
    controller.setChatShown(ROOM_ID, false);
    core.emit(appended(message(4)));
    visible = false;
    controller.setChatShown(ROOM_ID, true);
    await flush();
    expect(core.answered.markRoomRead).toHaveLength(1);
    visible = true;
    core.emit(appended(message(5)));
    await flush();
    expect(core.answered.markRoomRead?.at(-1)).toEqual([ROOM_ID, 5]);
  });

  test("another room starts with its chat: its messages are read", async () => {
    const { core, controller } = await started({ markReadIntervalMs: 0 }, false);
    controller.setChatShown(ROOM_ID, false);
    controller.selectRoom(OTHER);
    await flush();
    core.resolve("getRoom", OTHER_SNAPSHOT);
    core.resolve("readMessages", [message(1, { roomId: OTHER })]);
    await flush();
    expect(core.answered.markRoomRead?.at(-1)).toEqual([OTHER, 1]);
  });

  test("a failed call is sent again at a later change of the state", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const core = new FakeCore();
    core.manual("markRoomRead");
    const controller = createCoreController(core.api);
    controller.start();
    core.listen();
    await flush();
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary({ lastSeq: 3 })]);
    await flush();
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", messages(1, 3));
    await flush();
    expect(core.calls("markRoomRead")).toEqual([[ROOM_ID, 3]]);
    core.reject("markRoomRead", { kind: "database", message: "locked" });
    await flush();
    vi.advanceTimersByTime(MARK_READ_INTERVAL_MS);
    core.emit(roomChanged(summary({ lastSeq: 3, name: "Renamed" })));
    await flush();
    // The second call, with the same seq.
    expect(core.log.filter((step) => step === "markRoomRead")).toHaveLength(2);
    expect(core.calls("markRoomRead")).toEqual([[ROOM_ID, 3]]);
  });

  test("the stop of the controller stops a waiting call", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const { core, stop } = await started({}, false);
    core.emit(appended(message(4)));
    await flush();
    stop();
    await vi.advanceTimersByTimeAsync(MARK_READ_INTERVAL_MS);
    expect(core.answered.markRoomRead).toEqual([[ROOM_ID, 3]]);
  });
});

describe("the wizard", () => {
  const spec: NewRoom = {
    fullAuto: false,
    name: "New",
    brief: "",
    repoPath: "/work/repo",
    baseBranch: null,
    settings: DEFAULT_ROOM_SETTINGS,
    agents: [],
    moderator: null,
  };
  const template = { id: "t-1", name: "Loop", agentCount: 2, brief: "" };

  test("openWizard reads the templates; saveTemplate and deleteTemplate read them again", async () => {
    const { core, controller } = await started({}, false);
    core.manual("listTemplates");
    controller.openWizard();
    expect(controller.getState().view).toBe("wizard");
    expect(core.calls("listTemplates")).toEqual([[]]);
    core.resolve("listTemplates", [template]);
    await flush();
    expect(controller.getState().templates).toEqual([template]);

    const saved = controller.wizardApi.saveTemplate("Loop", spec, true);
    core.resolve("saveTemplate", template);
    await expect(saved).resolves.toEqual(template);
    expect(core.calls("saveTemplate")).toEqual([]);
    expect(core.calls("listTemplates")).toEqual([[]]);
    core.resolve("listTemplates", []);
    const deleted = controller.wizardApi.deleteTemplate("t-1");
    core.resolve("deleteTemplate", undefined);
    await deleted;
    await flush();
    expect(core.calls("listTemplates")).toEqual([[]]);
  });

  test("createRoom shows the new room in place of the wizard", async () => {
    const { core, controller } = await started({}, false);
    controller.openWizard();
    const created = controller.createRoom(spec);
    core.resolve("createRoom", OTHER_SNAPSHOT);
    await created;
    expect(controller.getState().view).toBe("room");
    expect(controller.getState().activeRoomId).toBe(OTHER);
  });

  test("a call of the wizard rejects with a CoreError", async () => {
    const { core, controller } = await started({}, false);
    const inspected = controller.wizardApi.inspectRepo("/nowhere");
    core.reject("inspectRepo", { kind: "invalid", message: "no folder" });
    await expect(inspected).rejects.toMatchObject({ kind: "invalid", message: "no folder" });
  });
});

describe("the room calls", () => {
  test("each call names its room and resolves with no value", async () => {
    const { core, controller } = await started({}, false);
    const paused = controller.setRoomState(OTHER, "pause");
    core.resolve("setRoomState", OTHER_SUMMARY);
    await expect(paused).resolves.toBeUndefined();
    void controller.updateRoom(ROOM_ID, { brief: "New brief", settings: null });
    void controller.answerClose(ROOM_ID, true);
    void controller.decideMessage(ROOM_ID, 4, { action: "refuse", reason: "no" });
    void controller.addMember(ROOM_ID, NEW_MEMBER);
    await flush();
    expect(core.calls("updateRoom")).toEqual([[ROOM_ID, { brief: "New brief", settings: null }]]);
    expect(core.calls("answerClose")).toEqual([[ROOM_ID, true]]);
    expect(core.calls("decideMessage")).toEqual([[ROOM_ID, 4, { action: "refuse", reason: "no" }]]);
    expect(core.calls("addMember")).toEqual([[ROOM_ID, NEW_MEMBER]]);
  });

  test("saveRoomTemplate reads the spec of the room, saves it, and reads the templates", async () => {
    const { core, controller } = await started({}, false);
    const saved = controller.saveRoomTemplate(ROOM_ID, "Loop", false);
    await flush();
    expect(core.calls("roomTemplate")).toEqual([[ROOM_ID]]);
    const spec = { name: "x" } as NewRoom;
    core.resolve("roomTemplate", spec);
    await flush();
    expect(core.calls("saveTemplate")).toEqual([["Loop", spec, false]]);
    core.resolve("saveTemplate", { id: "t", name: "Loop", agentCount: 0, brief: "" });
    await saved;
    // One read at start, one after the save.
    expect(core.answered.listTemplates).toHaveLength(2);
  });

  test("start reads the templates, so the members panel has their names before the wizard opens", async () => {
    const template = { id: "t-1", name: "Loop", agentCount: 2, brief: "" };
    const core = new FakeCore();
    core.manual("listTemplates");
    const controller = createCoreController(core.api, {});
    controller.start();
    core.listen();
    await flush();
    expect(core.calls("listTemplates")).toEqual([[]]);
    core.resolve("listTemplates", [template]);
    await flush();
    expect(controller.getState().view).not.toBe("wizard");
    expect(controller.getState().templates).toEqual([template]);
  });

  test("a refused action rejects with the CoreError of the core", async () => {
    const { core, controller } = await started({}, false);
    const resumed = controller.setRoomState(ROOM_ID, "resume");
    core.reject("setRoomState", { kind: "invalid", message: "the turn budget is used" });
    await expect(resumed).rejects.toMatchObject({
      kind: "invalid",
      message: "the turn budget is used",
    });
  });
});

describe("older room events (#260, docs/design-m2.md 11.3)", () => {
  // 700 messages and 900 room events of the room: 20 before the first
  // message, then about 5 for each 4 messages. The ids have gaps (the events
  // of other rooms). The core gives pages of 200, as the real core does.
  const MESSAGES = messages(1, 700);
  const EVENTS: RoomEventView[] = Array.from({ length: 900 }, (_, index) => ({
    id: 2 * index + 1,
    roomId: ROOM_ID,
    atSeq: index < 20 ? 0 : Math.floor(((index - 20) * 700) / 880) + 1,
    kind: { type: "resumed" },
    createdAt: index,
  }));

  function paged() {
    const core = new FakeCore();
    const truth = { events: [...EVENTS] };
    const eventCalls: (number | null)[][] = [];
    const api: CoreApi = {
      ...core.api,
      appInfo: () => Promise.resolve(INFO),
      listProviders: () => Promise.resolve([provider("a")]),
      listRooms: () => Promise.resolve([summary({ lastSeq: 700 }), OTHER_SUMMARY]),
      getRoom: (id) =>
        Promise.resolve(
          id === ROOM_ID ? { ...snapshot(), room: summary({ lastSeq: 700 }) } : OTHER_SNAPSHOT,
        ),
      readMessages: (id, after, limit) => {
        const all = id === ROOM_ID ? MESSAGES : [];
        const count = Math.min(limit ?? 200, 200);
        return Promise.resolve(
          after === null ? all.slice(-count) : all.filter((m) => m.seq > after).slice(0, count),
        );
      },
      readRoomEvents: (id, after, before, limit) => {
        eventCalls.push([after, before, limit]);
        const all = id === ROOM_ID ? truth.events : [];
        const count = Math.min(limit ?? 200, 200);
        return Promise.resolve(
          after !== null
            ? all.filter((e) => e.id > after).slice(0, count)
            : all.filter((e) => before === null || e.id < before).slice(-count),
        );
      },
    };
    const controller = createCoreController(api);
    return { core, truth, eventCalls, controller };
  }

  /** The cache holds the newest room events with no gap, and each one that the timeline can show. */
  function expectCovered(controller: CoreController, truth: RoomEventView[]): void {
    const room = controller.getState().room;
    expect(room).not.toBeNull();
    const events = room?.events ?? [];
    expect(events).toEqual(truth.slice(truth.length - events.length));
    const from = (room?.messages[0]?.seq ?? 1) - 1;
    expect(events.filter((e) => e.atSeq >= from)).toEqual(truth.filter((e) => e.atSeq >= from));
    expect(room !== null && eventsMissing(room)).toBe(false);
  }

  test("a snapshot and each Load older read the room events of the cached messages, page by page", async () => {
    const { core, truth, eventCalls, controller } = paged();
    controller.start();
    core.listen();
    await flush();
    const state = () => controller.getState();
    expect(state().room?.messages[0]?.seq).toBe(501);
    // More than one page of room events belongs to the last 200 messages.
    expect(EVENTS.filter((e) => e.atSeq >= 500).length).toBeGreaterThan(ROOM_EVENTS_LIMIT);
    expectCovered(controller, truth.events);
    expect(state().room?.eventsFromStart).toBe(false);
    expect(eventCalls.slice(0, 2)).toEqual([
      [null, null, ROOM_EVENTS_LIMIT],
      [null, defined(EVENTS[700], "event").id, ROOM_EVENTS_LIMIT],
    ]);

    // A live room event goes after the cache.
    const live: RoomEventView = { ...roomEvent(5000), atSeq: 700 };
    truth.events.push(live);
    core.emit(roomEventOf(live));
    await flush();
    expectCovered(controller, truth.events);

    await controller.loadOlder();
    await flush();
    expect(state().room?.messages[0]?.seq).toBe(301);
    expectCovered(controller, truth.events);

    await controller.loadOlder();
    await controller.loadOlder();
    await flush();
    expect(state().room?.messages[0]?.seq).toBe(1);
    // Each room event, also those before the first message, once and in id order.
    expect(state().room?.events).toEqual(truth.events);
    expect(state().room?.eventsFromStart).toBe(true);
    // Five pages of 200 for 900 events: each page once.
    expect(eventCalls.length).toBe(5);
    expect(eventCalls.slice(1).every(([after]) => after === null)).toBe(true);

    // A switch drops the cache. The way back reads the last pages again.
    controller.selectRoom(OTHER);
    await flush();
    expect(state().room?.events).toEqual([]);
    controller.selectRoom(ROOM_ID);
    await flush();
    expect(state().room?.messages[0]?.seq).toBe(501);
    expectCovered(controller, truth.events);
  });

  test("an older page of room events of a room that is no longer active is dropped", async () => {
    const core = new FakeCore();
    core.manual("readRoomEvents");
    const full = EVENTS.slice(-ROOM_EVENTS_LIMIT);
    const controller = createCoreController(core.api);
    controller.start();
    core.listen();
    await flush();
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [summary({ lastSeq: 700 }), OTHER_SUMMARY]);
    await flush();
    core.resolve("getRoom", { ...snapshot(), room: summary({ lastSeq: 700 }) });
    core.resolve("readMessages", MESSAGES.slice(-200));
    core.resolve("readRoomEvents", full);
    await flush();
    // The page before the first cached event waits.
    expect(core.calls("readRoomEvents")).toEqual([
      [ROOM_ID, null, defined(full[0], "event").id, ROOM_EVENTS_LIMIT],
    ]);
    controller.selectRoom(OTHER);
    core.resolve("readRoomEvents", EVENTS.slice(-2 * ROOM_EVENTS_LIMIT, -ROOM_EVENTS_LIMIT));
    await flush();
    expect(controller.getState().activeRoomId).toBe(OTHER);
    expect(controller.getState().room).toBeNull();
    core.resolve("getRoom", OTHER_SNAPSHOT);
    core.resolve("readMessages", []);
    core.resolve("readRoomEvents", [roomEvent(9000, OTHER)]);
    await flush();
    expect(controller.getState().room?.events).toEqual([roomEvent(9000, OTHER)]);
  });
});

describe("the guards and the retry of the older room event reads (#260, review of PR #264)", () => {
  // 20 messages and 30 room events; event i has `atSeq` floor((i - 1) * 2 / 3).
  // The core gives pages of 4 messages, the controller reads pages of 3 room
  // events. A read of room events waits while `hold` is set.
  type EventRead = {
    args: [after: number | null, before: number | null, limit: number | null];
    answer: () => void;
    fail: (reason: unknown) => void;
  };

  function smallCore() {
    const core = new FakeCore();
    const truth = {
      messages: messages(1, 20),
      events: Array.from(
        { length: 30 },
        (_, index): RoomEventView => ({
          id: index + 1,
          roomId: ROOM_ID,
          atSeq: Math.floor((index * 2) / 3),
          kind: { type: "resumed" },
          createdAt: index,
        }),
      ),
    };
    const io = {
      hold: false,
      /** Answers each read of room events with this page, when set (a core that does not agree with itself). */
      fixed: null as RoomEventView[] | null,
      reads: [] as EventRead[],
      messageReads: 0,
      eventReads: 0,
    };
    const page = (after: number | null, before: number | null, limit: number | null) => {
      const count = Math.min(limit ?? 200, 200);
      const all = truth.events;
      return after !== null
        ? all.filter((e) => e.id > after).slice(0, count)
        : all.filter((e) => before === null || e.id < before).slice(-count);
    };
    const api: CoreApi = {
      ...core.api,
      appInfo: () => Promise.resolve(INFO),
      listProviders: () => Promise.resolve([provider("a")]),
      listRooms: () => Promise.resolve([summary({ lastSeq: truth.messages.length })]),
      getRoom: () =>
        Promise.resolve({ ...snapshot(), room: summary({ lastSeq: truth.messages.length }) }),
      readMessages: (_, after, limit) => {
        io.messageReads += 1;
        const count = limit ?? 4;
        const all = truth.messages;
        return Promise.resolve(
          after === null ? all.slice(-count) : all.filter((m) => m.seq > after).slice(0, count),
        );
      },
      readRoomEvents: (_, after, before, limit) => {
        io.eventReads += 1;
        if (io.eventReads > 100) {
          // A loop of reads: stop it, so that the test fails and does not hang.
          return Promise.reject(new CoreError("unavailable", "too many reads"));
        }
        if (io.fixed !== null) {
          return Promise.resolve(io.fixed);
        }
        if (!io.hold) {
          return Promise.resolve(page(after, before, limit));
        }
        return new Promise((resolve, reject) => {
          io.reads.push({
            args: [after, before, limit],
            answer: () => resolve(page(after, before, limit)),
            fail: reject,
          });
        });
      },
    };
    const controller = createCoreController(api, { readLimit: 4, eventLimit: 3 });
    return { core, truth, io, controller };
  }

  async function startSmall() {
    const small = smallCore();
    small.controller.start();
    small.core.listen();
    await flush();
    return small;
  }

  function take(io: { reads: EventRead[] }, index = 0): EventRead {
    const [read] = io.reads.splice(index, 1);
    return defined(read, `held read ${index}`);
  }

  test("an old page that answers after a resync snapshot is dropped: no gap", async () => {
    const { core, truth, io, controller } = await startSmall();
    // Messages 17 to 20: the room events down to `atSeq` 15 (ids 22 to 30).
    expect(controller.getState().room?.events.map((e) => e.id)).toEqual(range(22, 30));
    io.hold = true;
    const older = controller.loadOlder();
    await flush();
    // The page before event 22 waits.
    expect(io.reads.map((read) => read.args)).toEqual([[null, 22, 3]]);
    // Six new room events, then a resync: its snapshot starts at event 34.
    for (let id = 31; id <= 36; id += 1) {
      const event: RoomEventView = { ...roomEvent(id), atSeq: 19 };
      truth.events.push(event);
      core.emit(roomEventOf(event));
    }
    await flush();
    void controller.resync();
    await flush();
    take(io, 1).answer(); // The last page of the snapshot: 34 to 36.
    await flush();
    expect(io.reads.map((read) => read.args)).toEqual([
      [null, 22, 3],
      [null, 34, 3],
    ]);
    // The old page answers first. It must not go before event 34.
    take(io).answer();
    await flush();
    expect(controller.getState().room?.events.map((e) => e.id)).toEqual(range(34, 36));
    io.hold = false;
    take(io).answer();
    await older;
    await flush();
    const events = controller.getState().room?.events ?? [];
    expect(events).toEqual(truth.events.slice(truth.events.length - events.length));
    expect(eventsMissing(defined(controller.getState().room ?? undefined, "room"))).toBe(false);
  });

  test("a full page that does not move the first event gives internal, with no endless reads", async () => {
    const small = smallCore();
    small.io.fixed = small.truth.events.slice(-3);
    small.controller.start();
    small.core.listen();
    await flush();
    expect(small.controller.getState().readErrors.room?.kind).toBe("internal");
    // The last page, then one page before it.
    expect(small.io.eventReads).toBe(2);
    await expect(small.controller.loadOlder()).rejects.toMatchObject({ kind: "internal" });
    expect(small.io.eventReads).toBe(3);
    // No message was added with no room events.
    expect(small.controller.getState().room?.messages[0]?.seq).toBe(17);
  });

  test("a failed read after the snapshot: Load older reads only the room events and clears the error", async () => {
    const small = smallCore();
    small.truth.messages = messages(1, 4);
    small.truth.events = small.truth.events.map((e) => ({ ...e, atSeq: Math.min(e.atSeq, 3) }));
    small.io.hold = true;
    small.controller.start();
    small.core.listen();
    await flush();
    take(small.io).answer(); // The last page: 28 to 30.
    await flush();
    take(small.io).fail(new CoreError("database", "the database failed"));
    await flush();
    const state = () => small.controller.getState();
    expect(state().readErrors.room?.kind).toBe("database");
    expect(state().room?.messages[0]?.seq).toBe(1);
    expect(eventsMissing(defined(state().room ?? undefined, "room"))).toBe(true);
    small.io.hold = false;
    const messageReads = small.io.messageReads;
    await small.controller.loadOlder();
    await flush();
    expect(small.io.messageReads).toBe(messageReads);
    expect(state().room?.events).toEqual(small.truth.events);
    expect(state().room?.eventsFromStart).toBe(true);
    expect(state().readErrors.room).toBeNull();
  });

  test("Load older reads the room events of its page first: a failed read adds no message", async () => {
    const { io, controller } = await startSmall();
    io.hold = true;
    const older = controller.loadOlder();
    await flush();
    take(io).fail(new CoreError("database", "the database failed"));
    await expect(older).rejects.toMatchObject({ kind: "database" });
    expect(controller.getState().room?.messages[0]?.seq).toBe(17);
    // A retry reads the room events, then the page.
    io.hold = false;
    await controller.loadOlder();
    await flush();
    const room = defined(controller.getState().room ?? undefined, "room");
    expect(room.messages[0]?.seq).toBe(13);
    expect(eventsMissing(room)).toBe(false);
  });
});

function range(first: number, last: number): number[] {
  return Array.from({ length: last - first + 1 }, (_, index) => first + index);
}
