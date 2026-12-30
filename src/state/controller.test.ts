// @vitest-environment node
// The state machine of the reads of the active room (the table at the top of
// controller.ts), tested with no React. A model of the core holds the true
// message log. Each test ends with `drain`, which delivers each event,
// answers each read and presses "Read again" until nothing waits, and then
// checks that the cache equals the true log.

import { describe, expect, test } from "vitest";
import roomsSource from "../../src-tauri/src/commands/rooms.rs?raw";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RoomSummary } from "../bindings/RoomSummary";
import { CoreError } from "../core/errors";
import { type CoreEvent, EVENTS } from "../core/events";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import { type CoreController, createCoreController, READ_LIMIT } from "./controller";
import { FakeCore, INFO } from "./fakeCore";
import {
  activity,
  activityEvent,
  appended,
  flushPromises,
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

const LIMIT = 3;

// The controller and the fake core use only promises, so a drain of the
// promise callbacks is a full step. No test here waits on a clock.
const flush = flushPromises;

/** The state of the model core that a read returns. */
type Model = {
  messages: MessageView[];
  members: MemberView[];
  room: RoomSummary;
  providers: ProviderStatus[];
};
type ReadKind = "readMessages" | "getRoom" | "listRooms" | "listProviders";
/**
 * An item of the event queue of the model core: an event, or the resync marker
 * of a loss, with the value and the version of the lost change.
 */
type Queued = { event: CoreEvent } | { resync: true; key: string; version: number };

class Harness {
  readonly core = new FakeCore();
  readonly controller: CoreController;
  /** The true message log of the room. */
  readonly truth: MessageView[] = [];
  /** The true members, the room and the providers. */
  readonly members: Record<string, MemberView> = { human: HUMAN, impl: member("impl") };
  room: RoomSummary = summary();
  providers: ProviderStatus[] = [provider("a")];
  /** Events that the core sent and the UI did not get yet, in order. */
  private inflight: Queued[] = [];
  /** The model at the time of each waiting call, oldest first, for each read. */
  private captured: Record<ReadKind, Model[]> = {
    readMessages: [],
    getRoom: [],
    listRooms: [],
    listProviders: [],
  };
  private stop: () => void = () => undefined;

  /**
   * `callTime: true` answers each read with the state of the core at the time
   * of the call, as the real core does. A held event can then be newer than
   * the snapshot. `false` answers with the state at the time of the answer.
   */
  constructor(
    readLimit = LIMIT,
    readonly callTime = false,
    /** The most messages of a room page (`read_messages` with no limit). The core gives 200. */
    readonly pageSize = 200,
  ) {
    const api = this.core.api;
    const capture =
      <A extends unknown[], R>(kind: ReadKind, call: (...args: A) => Promise<R>) =>
      (...args: A): Promise<R> => {
        this.captured[kind].push(this.model());
        return call(...args);
      };
    this.controller = createCoreController(
      {
        ...api,
        readMessages: capture("readMessages", api.readMessages),
        getRoom: capture("getRoom", api.getRoom),
        listRooms: capture("listRooms", api.listRooms),
        listProviders: capture("listProviders", api.listProviders),
      },
      { readLimit },
    );
  }

  get state() {
    return this.controller.getState();
  }

  seqs(): number[] {
    return this.state.room?.messages.map((item) => item.seq) ?? [];
  }

  /** The summary of the room as the core gives it: `lastSeq` is the last committed `seq`. */
  summary(): RoomSummary {
    return { ...this.room, lastSeq: this.truth.length };
  }

  model(): Model {
    return {
      messages: this.truth.slice(),
      members: Object.values(this.members),
      room: this.summary(),
      providers: this.providers,
    };
  }

  /** The model for the oldest waiting call of a read. */
  private take(kind: ReadKind): Model {
    const at = this.captured[kind].shift();
    return this.callTime && at !== undefined ? at : this.model();
  }

  /** Starts the app and shows the room with `count` messages. */
  async startWithRoom(count: number): Promise<void> {
    for (let index = 0; index < count; index += 1) {
      this.truth.push(message(this.truth.length + 1));
    }
    this.stop = this.controller.start();
    this.core.listen();
    await flush();
    this.core.resolve("appInfo", INFO);
    this.answerProviders();
    this.answerRooms();
    await flush();
    this.answerRoom();
    await flush();
    expectSuffix(this);
  }

  stopListening(): void {
    this.stop();
  }

  /**
   * The core sends a state event, or loses it. A lost event leaves a resync
   * marker at its place in the order (design 8.2), unless `marker` is false
   * (a lost message without a resync: only the next message shows the gap).
   */
  private send(event: CoreEvent, lost: boolean, marker = true): void {
    if (!lost) {
      this.inflight.push({ event });
    } else if (marker) {
      const value = Harness.valueOf(event);
      this.inflight.push({
        resync: true,
        key: value?.[0] ?? "",
        version: value === null ? 0 : Harness.versionOf(value[1]),
      });
    }
  }

  /** The core commits a message. Its event is delivered later, or never with `lost`. */
  commit(options: { lost?: boolean; deliver?: boolean; marker?: boolean } = {}): MessageView {
    const item = message(this.truth.length + 1);
    this.truth.push(item);
    this.send(appended(item), options.lost === true, options.marker ?? false);
    if (options.deliver === true) {
      this.deliverAll();
    }
    return item;
  }

  /** Commits `count` messages and loses each event, with no resync. */
  lose(count: number): void {
    for (let index = 0; index < count; index += 1) {
      this.commit({ lost: true });
    }
  }

  /** Each change of a value gets the next version, in the text of the value. */
  private version = 0;

  /** A delivery of a message fails: the core sends the message again with `failedFor`. */
  failDelivery(seq: number, lost = false): void {
    const index = seq - 1;
    const current = this.truth[index];
    if (current === undefined) {
      return;
    }
    this.version += 1;
    const item = {
      ...current,
      body: `message ${seq} v${this.version}`,
      failedFor: current.failedFor.length > 0 ? [] : ["impl"],
    };
    this.truth[index] = item;
    this.send(appended(item), lost);
  }

  /** The state of the agent changes. */
  changeMember(lost = false): void {
    const current = this.members.impl ?? member("impl");
    this.version += 1;
    const next = member("impl", {
      state: current.state === "idle" ? "running" : "idle",
      role: `implementer v${this.version}`,
    });
    this.members.impl = next;
    this.send(memberChanged(next), lost);
  }

  /** The state of the room changes. */
  changeRoom(lost = false): void {
    this.version += 1;
    this.room = summary({
      state: this.room.state === "running" ? "paused" : "running",
      name: `Review loop v${this.version}`,
    });
    this.send(roomChanged(this.summary()), lost);
  }

  deliverNext(): boolean {
    const item = this.inflight.shift();
    if (item === undefined) {
      return false;
    }
    if ("event" in item && this.reading()) {
      this.heldMaybe.push(item.event);
    }
    if (!("event" in item)) {
      this.repairing.set(item.key, Math.max(this.repairing.get(item.key) ?? 0, item.version));
    }
    this.core.emit("event" in item ? item.event : { name: "core://resync", payload: { lost: 1 } });
    return true;
  }

  deliverAll(): void {
    while (this.deliverNext()) {
      // Each event in order.
    }
  }

  /** The highest version of each value that the UI showed. */
  private shown = new Map<string, number>();

  /** The key and the version of a value, from its text (" v<n>" at the end). */
  private static versionOf(text: string): number {
    return Number(/ v(\d+)$/.exec(text)?.[1] ?? "0");
  }

  /** The key and the text of the value of an event, or null for another event. */
  private static valueOf(event: CoreEvent): [string, string] | null {
    switch (event.name) {
      case "message://appended":
        return [`message ${event.payload.seq}`, event.payload.body];
      case "member://changed":
        return [`member ${event.payload.id}`, event.payload.role];
      case "room://changed":
        return ["room", event.payload.name];
      default:
        return null;
    }
  }

  /**
   * The events that the UI got while a read waited, since that read started.
   * The gate can hold them and apply them after the read.
   */
  private heldMaybe: CoreEvent[] = [];

  /**
   * The highest version of each value in the events that the UI did not get
   * yet, and in the events that the gate can hold.
   */
  private coming(): Map<string, number> {
    const result = new Map<string, number>();
    const note = (event: CoreEvent) => {
      const value = Harness.valueOf(event);
      if (value !== null) {
        const [key, text] = value;
        result.set(key, Math.max(result.get(key) ?? 0, Harness.versionOf(text)));
      }
    };
    for (const event of this.heldMaybe) {
      note(event);
    }
    for (const item of this.inflight) {
      if (!("event" in item)) {
        continue;
      }
      note(item.event);
    }
    return result;
  }

  /**
   * The values whose newer change was lost, with the version of that change,
   * for each resync that arrived and whose reads have not all ended. Until
   * they end, such a value can show an older version: an old event of it can
   * come after a newer snapshot, and only the resync read brings the lost
   * change back (design 8.2).
   */
  private repairing = new Map<string, number>();

  /** Asks the controller for a resync, as the window does. No change was lost. */
  resync(): void {
    void this.controller.resync();
  }

  /** `true` while any read waits for its answer. */
  private reading(): boolean {
    return (["readMessages", "getRoom", "listRooms", "listProviders"] as const).some(
      (kind) => this.core.calls(kind).length > 0,
    );
  }

  /**
   * Checks that the UI never goes back to an older version of a value that
   * it showed, unless a newer event of that value is still on its way. A
   * snapshot can be newer than an event that the core sent before the read
   * and that the UI gets after it (design 8.2: the state ends on the newest
   * value). Any other step back is an error in the order of the gate. This
   * check sees it at once, also when a later event or resync would repair it.
   */
  expectNoStepBack(): void {
    const room = this.state.room;
    const values: [string, string][] = (room?.messages ?? []).map((item) => [
      `message ${item.seq}`,
      item.body,
    ]);
    for (const item of Object.values(room?.members ?? {})) {
      values.push([`member ${item.id}`, item.role]);
    }
    const summaryNow = this.state.rooms[ROOM_ID];
    if (summaryNow !== undefined) {
      values.push(["room", summaryNow.name]);
    }
    const coming = this.coming();
    const repair = new Map(this.repairing);
    for (const item of this.inflight) {
      if (!("event" in item)) {
        repair.set(item.key, Math.max(repair.get(item.key) ?? 0, item.version));
      }
    }
    if (!this.reading()) {
      // No read waits, so the gate holds nothing and each resync read ended.
      this.heldMaybe = [];
      this.repairing.clear();
    }
    for (const [key, text] of values) {
      const version = Harness.versionOf(text);
      const before = this.shown.get(key) ?? 0;
      if (version < before && (repair.get(key) ?? 0) < before) {
        expect(
          coming.get(key) ?? 0,
          `${key} went back from v${before} to v${version}, and no newer event comes`,
        ).toBeGreaterThanOrEqual(before);
        continue;
      }
      this.shown.set(key, version);
    }
  }

  get pendingReads(): number {
    return this.core.calls("readMessages").length;
  }

  /** Answers the oldest `read_messages` call from the true log, as the store does. */
  answerRead(): void {
    this.answerReadAt(0);
  }

  /**
   * Answers the waiting `read_messages` call at `index` (0 is the oldest)
   * from the true log, as the store does. The real `invoke` can answer calls
   * out of order.
   */
  answerReadAt(index: number): void {
    const [, afterSeq, limit] = this.core.calls("readMessages")[index] ?? [];
    if (afterSeq === undefined || limit === undefined) {
      throw new Error("no read waits");
    }
    const [at] = this.captured.readMessages.splice(index, 1);
    const log = (this.callTime && at !== undefined ? at : this.model()).messages;
    const max = limit ?? this.pageSize;
    const list =
      afterSeq === null ? log.slice(-max) : log.filter((item) => item.seq > afterSeq).slice(0, max);
    this.core.resolveAt("readMessages", index, list);
  }

  failRead(): void {
    this.captured.readMessages.shift();
    this.core.reject("readMessages", { kind: "unavailable", message: "the hub stopped" });
  }

  /**
   * Answers `get_room`, then the oldest `read_messages` when one waits. A
   * random run can have answered the `read_messages` of this room read before.
   */
  answerRoom(): void {
    const at = this.take("getRoom");
    this.core.resolve("getRoom", { room: at.room, members: at.members });
    // Its own page (the call with `afterSeq: null`), also when an older
    // re-read waits: a room snapshot can complete before an older re-read.
    const own = this.core.calls("readMessages").findIndex((call) => call[1] === null);
    if (own >= 0) {
      this.answerReadAt(own);
    } else if (this.pendingReads > 0) {
      this.answerRead();
    }
  }

  failRoom(): void {
    this.captured.getRoom.shift();
    this.core.reject("getRoom", { kind: "unavailable", message: "the hub stopped" });
  }

  answerRooms(): void {
    this.core.resolve("listRooms", [this.take("listRooms").room]);
  }

  answerProviders(): void {
    this.core.resolve("listProviders", this.take("listProviders").providers);
  }

  /** Answers one waiting read, of the kind that `pick` (0 to 1) chooses. */
  answerAny(pick: number): boolean {
    const kinds = (["readMessages", "getRoom", "listRooms", "listProviders"] as const).filter(
      (kind) => this.core.calls(kind).length > 0,
    );
    const kind = kinds[Math.floor(pick * kinds.length)];
    switch (kind) {
      case undefined:
        return false;
      case "readMessages":
        // A random waiting read, not only the oldest.
        this.answerReadAt(Math.floor(pick * 7919) % this.pendingReads);
        return true;
      case "getRoom":
        this.answerRoom();
        return true;
      case "listRooms":
        this.answerRooms();
        return true;
      case "listProviders":
        this.answerProviders();
        return true;
      default:
        return false;
    }
  }

  /**
   * Delivers, answers and presses "Read again" until nothing waits. Then
   * checks the cache against the true log, and with `model` also the
   * members, the room and the providers.
   */
  async drain(options: { model?: boolean } = {}): Promise<void> {
    for (let round = 0; round < 200; round += 1) {
      await flush();
      this.deliverAll();
      await flush();
      if (this.core.calls("getRoom").length > 0) {
        this.answerRoom();
        continue;
      }
      if (this.pendingReads > 0) {
        this.answerRead();
        continue;
      }
      if (this.core.calls("listRooms").length > 0) {
        this.answerRooms();
        continue;
      }
      if (this.core.calls("listProviders").length > 0) {
        this.answerProviders();
        continue;
      }
      const errors = this.state.readErrors;
      if (Object.values(errors).some((error) => error !== null)) {
        void this.controller.reload();
        continue;
      }
      break;
    }
    expect(this.pendingReads).toBe(0);
    expect(this.state.room?.stale).toBe(false);
    expect(this.state.readErrors).toEqual({
      providers: null,
      rooms: null,
      room: null,
      messages: null,
      templates: null,
      approvals: null,
      agentDefaults: null,
    });
    expectSuffix(this);
    if (options.model === true) {
      const members: Record<string, MemberView> = {};
      for (const item of Object.values(this.members)) {
        members[item.id] = item;
      }
      expect(this.state.room?.members).toEqual(members);
      expect(this.state.rooms[ROOM_ID]).toEqual(this.summary());
      expect(this.state.providers).toEqual(this.providers);
    }
  }
}

/**
 * Checks that the cache equals the end of the true log: the newest messages,
 * in order, with their newest values. With a room page smaller than the log,
 * the cache starts later than message 1 (older pages are read on demand).
 */
function expectSuffix(h: Harness): void {
  const cached = h.state.room?.messages ?? [];
  const first = cached[0]?.seq ?? h.truth.length + 1;
  expect(cached).toEqual(h.truth.slice(first - 1));
  if (h.truth.length <= h.pageSize) {
    expect(cached).toHaveLength(h.truth.length);
  }
}

/** Checks the invariant of the cache: in `seq` order, no gap, no duplicate. */
function expectContiguous(harness: Harness): void {
  const seqs = harness.seqs();
  for (let index = 1; index < seqs.length; index += 1) {
    expect(seqs[index]).toBe((seqs[index - 1] ?? 0) + 1);
  }
}

describe("the reported sequences", () => {
  test("a second gap in the events held during a re-read starts a new read (P2-1)", async () => {
    const h = new Harness(200);
    await h.startWithRoom(2);
    h.lose(2);
    h.commit({ deliver: true }); // 5: a gap
    await flush();
    expect(h.core.calls("readMessages")).toEqual([[ROOM_ID, 2, 200]]);
    h.lose(2); // 6 and 7: lost
    h.commit({ deliver: true }); // 8: held by the gate during the read
    // The core answers with the log at the time of the read: 3 to 5.
    h.core.resolve("readMessages", h.truth.slice(2, 5));
    await flush();
    // The held event 8 is a new gap, so a new read starts by itself.
    expect(h.core.calls("readMessages")).toEqual([[ROOM_ID, 5, 200]]);
    expect(h.state.room?.stale).toBe(true);
    await h.drain();
  });

  test("Read again reads again when a later page fails (P2-2)", async () => {
    const h = new Harness(3);
    await h.startWithRoom(2);
    h.lose(6);
    h.commit({ deliver: true }); // 9: a gap
    await flush();
    h.answerRead(); // 3 to 5, a full page
    await flush();
    expect(h.core.calls("readMessages")).toEqual([[ROOM_ID, 5, 3]]);
    expect(h.state.room?.stale).toBe(true);
    h.failRead();
    await flush();
    expect(h.state.readErrors.messages?.message).toBe("the hub stopped");
    expect(h.state.room?.stale).toBe(true);
    expect(h.pendingReads).toBe(0);

    const reload = h.controller.reload();
    expect(h.core.calls("readMessages")).toEqual([[ROOM_ID, 5, 3]]);
    expect(h.state.readErrors.messages).toBeNull();
    h.answerRead();
    await flush();
    h.answerRead();
    await reload;
    await h.drain();
  });

  test("a room://changed during get_room wins over the older snapshot (P2-4)", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    controller.start();
    core.listen();
    await flush();
    core.resolve("listRooms", [summary()]);
    await flush();
    expect(core.calls("getRoom")).toEqual([[ROOM_ID]]);
    core.emit(roomChanged(summary({ state: "paused" })));
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await flush();
    expect(controller.getState().rooms[ROOM_ID]?.state).toBe("paused");
  });

  test("a read that gives nothing new while the gap stays shows an error and stops", async () => {
    const h = new Harness(200);
    await h.startWithRoom(2);
    h.core.emit(appended(message(9)));
    await flush();
    // A core that does not agree with itself: the read has 9 but not 3 to 8.
    h.core.resolve("readMessages", [message(9)]);
    await flush();
    await flush();
    expect(h.pendingReads).toBe(0);
    expect(h.state.room?.stale).toBe(true);
    expect(h.state.readErrors.messages?.message).toBe("The messages after #2 are missing.");
  });
});

describe("a core that does not agree with itself", () => {
  test("a full page that does not join the cache stops after one read with an error", async () => {
    const h = new Harness(3);
    await h.startWithRoom(2);
    h.core.emit(appended(message(9)));
    await flush();
    // Each read answers a full page that starts after a gap: 4, 5, 6.
    for (let round = 0; round < 5 && h.pendingReads > 0; round += 1) {
      h.core.resolve("readMessages", [message(4), message(5), message(6)]);
      await flush();
    }
    expect(h.core.log.filter((step) => step === "readMessages")).toHaveLength(2); // start + 1
    expect(h.pendingReads).toBe(0);
    expect(h.seqs()).toEqual([1, 2]);
    expect(h.state.room?.stale).toBe(true);
    expect(h.state.readErrors.messages?.message).toBe("The messages after #2 are missing.");
    // A gap after the error starts no read by itself.
    h.core.emit(appended(message(10)));
    await flush();
    expect(h.pendingReads).toBe(0);
  });

  test("each read moves the end of the cache or ends with an error", async () => {
    const h = new Harness(3);
    await h.startWithRoom(2);
    h.lose(10);
    h.commit({ deliver: true }); // 13: a gap of 10
    await flush();
    let reads = 0;
    while (h.pendingReads > 0) {
      const before = h.seqs().at(-1) ?? 0;
      h.answerRead();
      reads += 1;
      await flush();
      expect((h.seqs().at(-1) ?? 0) > before || h.state.readErrors.messages !== null).toBe(true);
    }
    // 11 missing messages in pages of 3: 4 reads.
    expect(reads).toBe(4);
    await h.drain();
  });
});

test("READ_LIMIT is the limit of read_messages in the core", () => {
  const value = /pub const READ_MESSAGES_LIMIT: u32 = (\d+);/.exec(roomsSource)?.[1];
  expect(value).toBeDefined();
  expect(READ_LIMIT).toBe(Number(value));
});

/** Starts a controller on a fake core with one room and the given messages. Returns both. */
async function started(list: MessageView[] = [], readLimit = 200) {
  const core = new FakeCore();
  const controller = createCoreController(core.api, { readLimit });
  const stop = controller.start();
  core.listen();
  await flush();
  core.resolve("appInfo", INFO);
  core.resolve("listProviders", [provider("a")]);
  core.resolve("listRooms", [summary()]);
  await flush();
  core.resolve("getRoom", snapshot());
  core.resolve("readMessages", list);
  await flush();
  return { core, controller, stop };
}

describe("the resync rules of design 8.2", () => {
  test("core://resync starts a read of each part (the wiring)", async () => {
    const { core } = await started([message(1)]);
    core.emit({ name: EVENTS.coreResync, payload: { lost: 2 } });
    expect(core.calls("listProviders")).toEqual([[false]]);
    expect(core.calls("listRooms")).toEqual([[]]);
    expect(core.calls("getRoom")).toEqual([[ROOM_ID]]);
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, null, null]]);
  });

  test("a read of providers or rooms in flight does not count: one more read starts after it", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    controller.start();
    core.listen();
    await flush();
    // The first reads of the start wait. A resync arrives.
    const resync = controller.resync();
    expect(core.calls("listProviders")).toHaveLength(1);
    expect(core.calls("listRooms")).toHaveLength(1);
    core.resolve("listProviders", [provider("old")]);
    core.resolve("listRooms", []);
    await flush();
    // The answers of the reads in flight are applied, and a new read starts.
    expect(controller.getState().providers).toEqual([provider("old")]);
    expect(core.calls("listProviders")).toEqual([[false]]);
    expect(core.calls("listRooms")).toEqual([[]]);
    core.resolve("listProviders", [provider("new")]);
    core.resolve("listRooms", [summary({ state: "paused" })]);
    await flush();
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await resync;
    expect(controller.getState().providers).toEqual([provider("new")]);
    expect(controller.getState().rooms[ROOM_ID]?.state).toBe("paused");
  });

  test("an older providers answer that arrives late is dropped", async () => {
    const { core, controller } = await started();
    const resync = controller.resync();
    const refresh = controller.refreshProviders();
    expect(core.calls("listProviders")).toEqual([[false], [true]]);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    // The refresh started later. Its answer comes first, then the older plain read.
    core.resolveAt("listProviders", 1, [provider("newer")]);
    await refresh;
    core.resolve("listProviders", [provider("older")]);
    await resync;
    expect(controller.getState().providers).toEqual([provider("newer")]);
  });

  test("an older list_rooms answer does not replace a newer room summary of a snapshot", async () => {
    const { core, controller } = await started();
    // A resync: the list read waits, and the room read fails.
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.reject("getRoom", { kind: "unavailable", message: "busy" });
    core.resolve("readMessages", []);
    await flush();
    // The room changes. The event is held, because the list read waits.
    core.emit(roomChanged(summary({ state: "paused" })));
    // Read again: the new room read is sent after the change.
    const reload = controller.reload();
    core.resolve("getRoom", { room: summary({ state: "paused" }), members: [HUMAN] });
    core.resolve("readMessages", []);
    await reload;
    expect(controller.getState().rooms[ROOM_ID]?.state).toBe("paused");
    // The list was made before the change: it is older for this room.
    core.resolve("listRooms", [summary({ state: "running" })]);
    await resync;
    expect(controller.getState().rooms[ROOM_ID]?.state).toBe("paused");
  });

  test("a storm of resyncs gives at most two reads of each part", async () => {
    const { core, controller } = await started([message(1)]);
    const all = Array.from({ length: 50 }, () => controller.resync());
    expect(core.calls("listProviders")).toHaveLength(1);
    expect(core.calls("listRooms")).toHaveLength(1);
    expect(core.calls("getRoom")).toHaveLength(1);
    for (let round = 0; round < 2; round += 1) {
      core.resolve("listProviders", [provider("a")]);
      core.resolve("listRooms", [summary()]);
      core.resolve("getRoom", snapshot());
      core.resolve("readMessages", [message(1)]);
      await flush();
    }
    await Promise.all(all);
    const count = (name: string) => core.log.filter((step) => step === name).length;
    // One read at the start and two for the storm.
    expect(count("listProviders")).toBe(3);
    expect(count("listRooms")).toBe(3);
    expect(count("getRoom")).toBe(3);
  });

  test("the promise of resync() resolves after the last read of each part", async () => {
    const { core, controller } = await started();
    let done = false;
    void controller.resync().then(() => {
      done = true;
    });
    void controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await flush();
    // The second resync asked for one more read of each part.
    expect(core.calls("getRoom")).toHaveLength(1);
    expect(done).toBe(false);
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await flush();
    expect(done).toBe(true);
  });

  test("a resync before the listeners exist reads nothing", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    await controller.resync();
    expect(core.log).toEqual([]);
  });

  test("a failed room read of a resync shows its error, and reload reads the room again", async () => {
    const { core, controller } = await started([message(1)]);
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.reject("getRoom", { kind: "unavailable", message: "the hub stopped" });
    core.resolve("readMessages", []);
    await resync;
    const state = controller.getState();
    expect(state.room).not.toBeNull();
    expect(state.readErrors.room).toEqual(new CoreError("unavailable", "the hub stopped"));
    // No read starts by itself.
    expect(core.calls("getRoom")).toHaveLength(0);
    const reload = controller.reload();
    expect(core.calls("getRoom")).toEqual([[ROOM_ID]]);
    expect(controller.getState().readErrors.room).toBeNull();
    core.resolve("getRoom", snapshot([member("impl", { state: "running" })]));
    core.resolve("readMessages", [message(1)]);
    await reload;
    expect(controller.getState().room?.members.impl?.state).toBe("running");
  });

  test("a failed list_rooms of a resync shows its error, and reload reads the rooms again", async () => {
    const { core, controller } = await started();
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.reject("listRooms", { kind: "database", message: "locked" });
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await resync;
    expect(controller.getState().readErrors.rooms?.kind).toBe("database");
    const reload = controller.reload();
    expect(core.calls("listRooms")).toEqual([[]]);
    core.resolve("listRooms", [summary()]);
    await reload;
    expect(controller.getState().readErrors.rooms).toBeNull();
  });

  test("a re-read that fails after a resync snapshot replaced the cache shows no error", async () => {
    const { core, controller } = await started([message(1)], 3);
    // A gap starts a re-read, then a resync starts a room read.
    core.emit(appended(message(3)));
    await flush();
    const resync = controller.resync();
    expect(core.calls("readMessages")).toEqual([
      [ROOM_ID, 1, 3],
      [ROOM_ID, null, null],
    ]);
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    // The page of the room comes first, then the re-read fails.
    core.resolveAt("readMessages", 1, messages(1, 3));
    await flush();
    core.reject("readMessages", { kind: "unavailable", message: "late" });
    await resync;
    await flush();
    const state = controller.getState();
    expect(state.readErrors.messages).toBeNull();
    expect(state.room?.stale).toBe(false);
    expect(state.room?.messages.map((item) => item.seq)).toEqual([1, 2, 3]);
  });

  test("a page of a re-read that arrives after a resync snapshot is dropped", async () => {
    const { core, controller } = await started([message(1)], 3);
    core.emit(appended(message(3)));
    await flush();
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    // The snapshot comes first with the newer message 2. Then the page of the
    // re-read, which the core made before, comes with the older message 2.
    core.resolveAt("readMessages", 1, [
      message(1),
      message(2, { failedFor: ["impl"] }),
      message(3),
    ]);
    await flush();
    core.resolve("readMessages", [message(2), message(3)]);
    await resync;
    await flush();
    expect(controller.getState().room?.messages[1]?.failedFor).toEqual(["impl"]);
    expect(core.calls("readMessages")).toEqual([]);
  });
});

describe("each drop rule", () => {
  /**
   * The room is `running`. Change 1 (`paused`) arrives while a resync waits
   * and is held. Change 2 (`closed`) is lost, and its resync asks for one
   * more read of each part. `failRooms` or `failRoom` makes that second read
   * of one part fail, so that only the other part can drop the old change 1.
   */
  async function roomChangeWithLoss(fail: "rooms" | "room") {
    const { core, controller } = await started();
    const first = controller.resync();
    core.resolve("listProviders", []);
    await flush();
    core.emit(roomChanged(summary({ state: "paused" })));
    const second = controller.resync();
    // The first reads answer with the state from before change 1.
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await flush();
    core.resolve("listProviders", []);
    const closed = summary({ state: "closed" });
    if (fail === "rooms") {
      core.reject("listRooms", { kind: "unavailable", message: "busy" });
      core.resolve("getRoom", { room: closed, members: [HUMAN, member("impl")] });
    } else {
      core.resolve("listRooms", [closed]);
      core.reject("getRoom", { kind: "unavailable", message: "busy" });
    }
    core.resolve("readMessages", []);
    await Promise.all([first, second]);
    return controller.getState().rooms[ROOM_ID]?.state;
  }

  test("a room snapshot drops a held room://changed that it covers", async () => {
    expect(await roomChangeWithLoss("rooms")).toBe("closed");
  });

  test("a list_rooms result drops a held room://changed that it covers", async () => {
    expect(await roomChangeWithLoss("room")).toBe("closed");
  });

  test("a list_providers result drops a held providers://changed that it covers", async () => {
    const { core, controller } = await started();
    const refresh = controller.refreshProviders();
    // Change 1 arrives while the refresh waits. Change 2 is lost.
    core.emit(providersChanged([provider("one")]));
    const resync = controller.resync();
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    // The refresh answers with the state from before change 1, the plain read after change 2.
    core.resolve("listProviders", [provider("zero")]);
    await refresh;
    core.resolve("listProviders", [provider("two")]);
    await resync;
    expect(controller.getState().providers).toEqual([provider("two")]);
  });

  test("a resync while create_room waits reads the room after its snapshot", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    controller.start();
    core.listen();
    await flush();
    core.resolve("listProviders", []);
    core.resolve("listRooms", []);
    await flush();
    const created = controller.createRoom({
      fullAuto: false,
      name: "Room",
      brief: "",
      repoPath: "/x",
      agents: [],
      baseBranch: null,
      settings: DEFAULT_ROOM_SETTINGS,
      moderator: null,
    });
    // The change of impl to idle is lost, and the resync arrives.
    core.emit({ name: EVENTS.coreResync, payload: { lost: 1 } });
    core.resolve("createRoom", snapshot([HUMAN, member("impl", { state: "starting" })]));
    await created;
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    await flush();
    expect(core.calls("getRoom")).toEqual([[ROOM_ID]]);
    core.resolve("getRoom", snapshot([HUMAN, member("impl", { state: "idle" })]));
    core.resolve("readMessages", []);
    await flush();
    expect(controller.getState().room?.members.impl?.state).toBe("idle");
  });

  test("an old list_rooms that answers last keeps the newer room of create_room (review round 2, P2-2)", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    controller.start();
    core.listen();
    await flush();
    core.resolve("listProviders", []);
    core.resolve("listRooms", []);
    await flush();
    const created = controller.createRoom({
      fullAuto: false,
      name: "Room",
      brief: "",
      repoPath: "/x",
      agents: [],
      baseBranch: null,
      settings: DEFAULT_ROOM_SETTINGS,
      moderator: null,
    });
    void controller.resync(); // its list_rooms is served before the commit
    await flush();
    core.emit(roomChanged(summary())); // the commit; held
    core.resolve("createRoom", snapshot([HUMAN, member("impl", { state: "starting" })]));
    await created;
    await flush();
    core.resolve("getRoom", snapshot()); // the room read after create_room drops the held event
    core.resolve("readMessages", []);
    await flush();
    core.resolve("listProviders", []);
    core.resolve("listRooms", []); // the old list answers last
    await flush();
    expect(controller.getState().rooms[ROOM_ID]).toEqual(summary());
    expect(controller.getState().activeRoomId).toBe(ROOM_ID);
  });

  test("a snapshot older than the last applied one of its room is dropped", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    controller.start();
    core.listen();
    await flush();
    core.resolve("listProviders", []);
    core.resolve("listRooms", []);
    await flush();
    const created = controller.createRoom({
      fullAuto: false,
      name: "Room",
      brief: "",
      repoPath: "/x",
      agents: [],
      baseBranch: null,
      settings: DEFAULT_ROOM_SETTINGS,
      moderator: null,
    });
    // A focus starts a resync. The list makes the room active, and its room
    // read answers before create_room does.
    void controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    await flush();
    core.resolve("getRoom", snapshot([HUMAN, member("impl", { state: "idle" })]));
    core.resolve("readMessages", []);
    await flush();
    core.resolve("createRoom", snapshot([HUMAN, member("impl", { state: "starting" })]));
    await created;
    await flush();
    expect(controller.getState().room?.members.impl?.state).toBe("idle");
  });

  test("a room read of a room that is no longer active changes nothing", async () => {
    const { core, controller } = await started();
    void controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    // A new room becomes active while the read of room-1 waits.
    const created = controller.createRoom({
      fullAuto: false,
      name: "Two",
      brief: "",
      repoPath: "/x",
      agents: [],
      baseBranch: null,
      settings: DEFAULT_ROOM_SETTINGS,
      moderator: null,
    });
    core.resolve("createRoom", { room: summary({ id: "room-2", name: "Two" }), members: [] });
    await created;
    expect(controller.getState().activeRoomId).toBe("room-2");
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await flush();
    expect(controller.getState().activeRoomId).toBe("room-2");
  });

  test("a snapshot drops a held message event that it covers (review round 1, P2-3)", async () => {
    const { core, controller } = await started(messages(1, 3), 3);
    // Message 5 starts a re-read.
    core.emit(appended(message(5)));
    await flush();
    // v1 of message 2 arrives and is held. v2 is lost, and the resync arrives.
    core.emit(appended(message(2, { body: "message 2 v1" })));
    core.emit({ name: EVENTS.coreResync, payload: { lost: 1 } });
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    // The room page answers first, with v2. Then the re-read page (older) arrives.
    core.resolveAt("readMessages", 1, [
      message(1),
      message(2, { body: "message 2 v2" }),
      message(3),
      message(4),
      message(5),
    ]);
    await flush();
    core.resolve("readMessages", [message(4), message(5)]);
    await flush();
    expect(controller.getState().room?.messages[1]?.body).toBe("message 2 v2");
  });
});

describe("older pages (loadOlder)", () => {
  test("reads the page before the oldest cached message and puts it first", async () => {
    const { core, controller } = await started([message(5), message(6), message(7)], 3);
    const older = controller.loadOlder();
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, 1, 3]]);
    core.resolve("readMessages", [message(2), message(3), message(4)]);
    await older;
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual([
      2, 3, 4, 5, 6, 7,
    ]);
    const last = controller.loadOlder();
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, 0, 1]]);
    core.resolve("readMessages", [message(1)]);
    await last;
    // The first message is 1: no older page, no read.
    await controller.loadOlder();
    expect(core.calls("readMessages")).toEqual([]);
  });

  test("a resync keeps the older pages that join its page and reads them again (review P2-2)", async () => {
    const { core, controller } = await started(messages(5, 7), 3);
    const older = controller.loadOlder();
    core.resolve("readMessages", messages(2, 4));
    await older;
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", messages(5, 7));
    await flush();
    // The page is 5 to 7. The older part 2 to 4 joins it: kept, and read again.
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, 1, 3]]);
    core.resolve("readMessages", [message(2), message(3, { failedFor: ["impl"] }), message(4)]);
    await resync;
    const cache = controller.getState().room?.messages ?? [];
    expect(cache.map((item) => item.seq)).toEqual([2, 3, 4, 5, 6, 7]);
    expect(cache[1]?.failedFor).toEqual(["impl"]);
  });

  /** Answers one room read of a resync: the lists, the room, its page, and each read again. */
  async function answerResync(
    core: FakeCore,
    page: MessageView[],
    log: MessageView[],
  ): Promise<number> {
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", page);
    await flush();
    // Answer each read again (`afterSeq` set); the page of a next room read waits.
    let reads = 0;
    for (;;) {
      const index = core.calls("readMessages").findIndex((call) => call[1] !== null);
      const call = core.calls("readMessages")[index];
      if (call === undefined) {
        return reads;
      }
      const [, afterSeq, limit] = call;
      const from = afterSeq ?? 0;
      core.resolveAt(
        "readMessages",
        index,
        log.filter((item) => item.seq > from).slice(0, limit ?? 200),
      );
      reads += 1;
      await flush();
    }
  }

  test("loaded pages stay across two room reads in a row (a focus and visibilitychange)", async () => {
    const log = messages(1, 9);
    const { core, controller } = await started(messages(7, 9), 3);
    const older = controller.loadOlder();
    core.resolve("readMessages", messages(4, 6));
    await older;
    // Two resyncs: one room read, then one more ("again").
    const first = controller.resync();
    const second = controller.resync();
    expect(await answerResync(core, messages(7, 9), log)).toBe(1);
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual(
      messages(4, 9).map((item) => item.seq),
    );
    expect(await answerResync(core, messages(7, 9), log)).toBe(1);
    await Promise.all([first, second]);
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual(
      messages(4, 9).map((item) => item.seq),
    );
  });

  test("live messages after one loadOlder are not read again (review round 1 of PR #135, P2-1)", async () => {
    const log = messages(1, 69);
    const { core, controller } = await started(messages(7, 9), 3);
    const older = controller.loadOlder();
    core.resolve("readMessages", messages(4, 6));
    await older;
    for (const batch of [
      [10, 39],
      [40, 49],
      [50, 59],
      [60, 69],
    ] as const) {
      for (let seq = batch[0]; seq <= batch[1]; seq += 1) {
        core.emit(appended(message(seq)));
      }
      const resync = controller.resync();
      // The page is the last 3 messages; the loaded pages (4 to 6) are far below it.
      expect(await answerResync(core, messages(batch[1] - 2, batch[1]), log)).toBe(0);
      await resync;
      expect(controller.getState().room?.messages[0]?.seq).toBe(batch[1] - 2);
    }
  });

  test("a snapshot that keeps nothing ends the range, so a later loadOlder starts a new one (review round 2, P2-1)", async () => {
    const log = messages(1, 30);
    const { core, controller } = await started(messages(7, 9), 3);
    const first = controller.loadOlder();
    core.resolve("readMessages", messages(4, 6));
    await first;
    for (let seq = 10; seq <= 30; seq += 1) {
      core.emit(appended(message(seq)));
    }
    // The page moved past the loaded pages: the snapshot keeps nothing.
    let resync = controller.resync();
    expect(await answerResync(core, messages(28, 30), log)).toBe(0);
    await resync;
    expect(controller.getState().room?.messages[0]?.seq).toBe(28);
    // A new page of older messages stays at the next focus, and is read again.
    const second = controller.loadOlder();
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, 24, 3]]);
    core.resolve("readMessages", messages(25, 27));
    await second;
    resync = controller.resync();
    expect(await answerResync(core, messages(28, 30), log)).toBe(1);
    await resync;
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual(
      messages(25, 30).map((item) => item.seq),
    );
  });

  test("create_room ends the range of the room before it (review round 2, P3-1)", async () => {
    const { core, controller } = await started(messages(7, 9), 3);
    const older = controller.loadOlder();
    core.resolve("readMessages", messages(4, 6));
    await older;
    const two = summary({ id: "room-2", name: "Two" });
    const created = controller.createRoom({
      fullAuto: false,
      name: "Two",
      brief: "",
      repoPath: "/x",
      agents: [],
      baseBranch: null,
      settings: DEFAULT_ROOM_SETTINGS,
      moderator: null,
    });
    core.resolve("createRoom", { room: two, members: [] });
    await created;
    const inTwo = (seq: number) => message(seq, { roomId: "room-2" });
    for (let seq = 1; seq <= 9; seq += 1) {
      core.emit(appended(inTwo(seq)));
    }
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary(), two]);
    core.resolve("getRoom", { room: two, members: [] });
    core.resolve("readMessages", [inTwo(7), inTwo(8), inTwo(9)]);
    await resync;
    // Messages 4 to 6 of room-2 came live: they are not older pages.
    expect(core.calls("readMessages")).toEqual([]);
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual([7, 8, 9]);
  });

  test("live messages between the loaded pages and the page stay as the bridge until the window passes the pages", async () => {
    // readLimit 3, keepOlderPages 2: the window is the 6 messages before the page.
    const log = messages(1, 17);
    const { core, controller } = await started(messages(7, 9), 3);
    const older = controller.loadOlder();
    core.resolve("readMessages", messages(4, 6));
    await older;
    const steps: [number, number, number[], number][] = [
      // live messages up to, the page first, the cache after, the reads again
      [11, 9, [4, 5, 6, 7, 8, 9, 10, 11], 2],
      [14, 12, [6, 7, 8, 9, 10, 11, 12, 13, 14], 2],
      [17, 15, [15, 16, 17], 0],
    ];
    let next = 10;
    for (const [upTo, pageFirst, cache, reads] of steps) {
      for (; next <= upTo; next += 1) {
        core.emit(appended(message(next)));
      }
      const resync = controller.resync();
      expect(await answerResync(core, messages(pageFirst, upTo), log)).toBe(reads);
      await resync;
      expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual(cache);
    }
  });

  test("the kept range ends at the first seq of the page in seq order, not at the first raw item", async () => {
    const { core, controller } = await started(messages(7, 9), 3);
    const older = controller.loadOlder();
    core.resolve("readMessages", messages(4, 6));
    await older;
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    // A page in another order: its first seq is 7, not 9.
    core.resolve("readMessages", [message(9), message(7), message(8)]);
    await flush();
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, 3, 3]]);
    core.resolve("readMessages", messages(4, 6));
    await resync;
    expect(core.calls("readMessages")).toEqual([]);
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual(
      messages(4, 9).map((item) => item.seq),
    );
  });

  test("a list_rooms result drops a cached room that it does not hold when the room is older", async () => {
    const { core, controller } = await started();
    core.emit(roomChanged(summary({ id: "room-2", name: "Two" })));
    expect(controller.getState().rooms["room-2"]).toBeDefined();
    // The list is read after the event: the core has no room-2 now.
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await resync;
    expect(controller.getState().rooms["room-2"]).toBeUndefined();
  });

  test("a resync keeps at most keepOlderPages pages of older messages, and reads only them again", async () => {
    // readLimit 3, keepOlderPages 2: at most 6 older messages stay.
    const { core, controller } = await started(messages(13, 15), 3);
    const pages: [number, number][] = [
      [10, 12],
      [7, 9],
      [4, 6],
      [1, 3],
    ];
    for (const [from, to] of pages) {
      const older = controller.loadOlder();
      core.resolve("readMessages", messages(from, to));
      await older;
    }
    expect(controller.getState().room?.messages[0]?.seq).toBe(1);
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", messages(13, 15));
    await flush();
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, 6, 3]]);
    core.resolve("readMessages", messages(7, 9));
    await flush();
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, 9, 3]]);
    core.resolve("readMessages", messages(10, 12));
    await resync;
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual(
      messages(7, 15).map((item) => item.seq),
    );
    expect(core.calls("readMessages")).toEqual([]);
  });

  test("a resync whose page does not join the older pages drops them; hasOlder then stays true", async () => {
    const { core, controller } = await started(messages(5, 7), 3);
    const older = controller.loadOlder();
    core.resolve("readMessages", messages(2, 4));
    await older;
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    // Many new messages: the page is 300 to 302, far after the cache.
    core.resolve("readMessages", messages(300, 302));
    await resync;
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual([300, 301, 302]);
    expect(core.calls("readMessages")).toEqual([]);
  });

  test("two calls share one read", async () => {
    const { core, controller } = await started([message(4)], 3);
    const first = controller.loadOlder();
    const second = controller.loadOlder();
    expect(core.calls("readMessages")).toHaveLength(1);
    core.resolve("readMessages", [message(1), message(2), message(3)]);
    await Promise.all([first, second]);
  });

  test("an event during the read is held and applied after the page", async () => {
    const { core, controller } = await started([message(4)], 3);
    const older = controller.loadOlder();
    core.emit(appended(message(2, { failedFor: ["impl"] })));
    core.resolve("readMessages", [message(1), message(2), message(3)]);
    await older;
    expect(controller.getState().room?.messages[1]?.failedFor).toEqual(["impl"]);
  });

  test("a failed read and a page that does not join reject with a CoreError", async () => {
    const { core, controller } = await started([message(5)], 3);
    const failed = expect(controller.loadOlder()).rejects.toEqual(
      new CoreError("unavailable", "stopped"),
    );
    core.reject("readMessages", { kind: "unavailable", message: "stopped" });
    await failed;
    const gap = expect(controller.loadOlder()).rejects.toEqual(
      new CoreError("internal", "The messages before #5 are missing."),
    );
    core.resolve("readMessages", [message(1), message(2)]);
    await gap;
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual([5]);
  });

  test("a page that arrives after a resync snapshot is dropped", async () => {
    const { core, controller } = await started([message(4)], 3);
    const older = controller.loadOlder();
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    // The snapshot comes first and replaces the cache. The older page then
    // comes, made before the snapshot: it is dropped.
    core.resolveAt("readMessages", 1, [message(4), message(5)]);
    await resync;
    core.resolve("readMessages", [message(1), message(2), message(3)]);
    await older;
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual([4, 5]);
  });
});

describe("resync (core://resync, issue #102)", () => {
  test("reads each snapshot again and gets each change whose event was lost", async () => {
    const h = new Harness(200);
    await h.startWithRoom(3);
    // The core lost these events: a member change, a room change, new
    // providers, and two new messages.
    h.commit({ lost: true });
    h.commit({ lost: true });
    const resync = h.controller.resync();
    expect(h.core.calls("listProviders")).toEqual([[false]]);
    expect(h.core.calls("listRooms")).toEqual([[]]);
    expect(h.core.calls("getRoom")).toEqual([[ROOM_ID]]);
    expect(h.core.calls("readMessages")).toEqual([[ROOM_ID, null, null]]);
    h.core.resolve("listProviders", [provider("new")]);
    h.core.resolve("listRooms", [summary({ state: "paused" })]);
    h.core.resolve("getRoom", {
      room: summary({ state: "paused" }),
      members: [member("impl", { state: "error" })],
    });
    h.answerRead();
    await resync;
    expect(h.state.providers).toEqual([provider("new")]);
    expect(h.state.rooms[ROOM_ID]?.state).toBe("paused");
    expect(h.state.room?.members.impl?.state).toBe("error");
    expect(h.seqs()).toEqual([1, 2, 3, 4, 5]);
    await h.drain();
  });

  test("after it, the state equals a fresh read, with events during the reads, and activity stays", async () => {
    const paused = summary({ state: "paused" });
    // A: the app that lost events.
    const a = new Harness(200);
    await a.startWithRoom(3);
    a.core.emit(activityEvent(activity("impl", "text", { text: "Working" })));
    a.lose(2); // 4 and 5: lost
    const resync = a.controller.resync();
    // During the reads: a member change and message 6. The reads are older.
    a.core.emit(memberChanged(member("impl", { state: "running" })));
    a.commit({ deliver: true });
    a.core.resolve("listProviders", [provider("new")]);
    a.core.resolve("listRooms", [paused]);
    a.core.resolve("getRoom", {
      room: paused,
      members: [HUMAN, member("impl", { state: "error" })],
    });
    a.core.resolve("readMessages", a.truth.slice(0, 5));
    await resync;
    await flush();

    // B: a fresh app that reads the final state of the core.
    const core = new FakeCore();
    const fresh = createCoreController(core.api);
    fresh.start();
    core.listen();
    await flush();
    core.resolve("appInfo", INFO);
    // The final summary of the core holds the last `seq`.
    const final = { ...paused, lastSeq: a.truth.length };
    core.resolve("listProviders", [provider("new")]);
    core.resolve("listRooms", [final]);
    await flush();
    core.resolve("getRoom", {
      room: final,
      members: [HUMAN, member("impl", { state: "running" })],
    });
    core.resolve("readMessages", a.truth);
    await flush();

    const after = a.state;
    const expected = fresh.getState();
    expect(after.providers).toEqual(expected.providers);
    expect(after.rooms).toEqual(expected.rooms);
    expect(after.activeRoomId).toEqual(expected.activeRoomId);
    expect(after.readErrors).toEqual(expected.readErrors);
    expect(after.room?.members).toEqual(expected.room?.members);
    expect(after.room?.messages).toEqual(expected.room?.messages);
    expect(after.room?.stale).toBe(false);
    // The live activity is not a part of a snapshot. It stays.
    expect(after.room?.activity.impl?.text).toBe("Working");
  });

  test("the events during the resync are held and applied after it", async () => {
    const h = new Harness(200);
    await h.startWithRoom(2);
    const resync = h.controller.resync();
    h.core.emit(memberChanged(member("impl", { state: "running" })));
    h.core.emit(roomChanged(summary({ state: "paused" })));
    h.commit({ deliver: true });
    expect(h.state.room?.members.impl?.state).toBe("idle");
    h.core.resolve("listProviders", []);
    h.core.resolve("listRooms", [summary()]);
    h.core.resolve("getRoom", snapshot());
    h.core.resolve("readMessages", h.truth.slice(0, 2));
    await resync;
    expect(h.state.room?.members.impl?.state).toBe("running");
    expect(h.state.rooms[ROOM_ID]?.state).toBe("paused");
    expect(h.seqs()).toEqual([1, 2, 3]);
  });

  test("a resync during a room read reads the room again after it", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    controller.start();
    core.listen();
    await flush();
    core.resolve("listRooms", [summary()]);
    await flush();
    expect(core.calls("getRoom")).toHaveLength(1);
    void controller.resync();
    // The room read that started before the resync can be older than the lost events.
    expect(core.calls("getRoom")).toHaveLength(1);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await flush();
    expect(core.calls("getRoom")).toHaveLength(1);
    core.resolve("getRoom", snapshot([member("impl", { state: "running" })]));
    core.resolve("readMessages", []);
    await flush();
    expect(controller.getState().room?.members.impl?.state).toBe("running");
  });

  test("a resync replaces the cache with the page when loadOlder added nothing (live messages)", async () => {
    const h = new Harness(200);
    await h.startWithRoom(3);
    const resync = h.controller.resync();
    h.core.resolve("listProviders", []);
    h.core.resolve("listRooms", [summary()]);
    h.core.resolve("getRoom", snapshot());
    // The page holds only the newest message. Messages 1 and 2 came live,
    // not from loadOlder: the snapshot replaces the cache, with no extra read.
    h.core.resolve("readMessages", [message(3, { failedFor: ["impl"] })]);
    await resync;
    expect(h.seqs()).toEqual([3]);
    expect(h.core.calls("readMessages")).toEqual([]);
  });

  test("2000 live messages do not make a resync read more (review round 2, P2-1)", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    controller.start();
    core.listen();
    await flush();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    await flush();
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", messages(1, 200));
    await flush();
    for (let seq = 201; seq <= 2200; seq += 1) {
      core.emit(appended(message(seq)));
    }
    expect(controller.getState().room?.messages).toHaveLength(2200);
    const resync = controller.resync();
    core.resolve("listProviders", []);
    core.resolve("listRooms", [summary()]);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", messages(2001, 2200));
    await flush();
    // One page, and no read again of the live messages.
    expect(core.calls("readMessages")).toEqual([]);
    await resync;
    expect(controller.getState().room?.messages.map((item) => item.seq)).toEqual(
      messages(2001, 2200).map((item) => item.seq),
    );
    expect(core.log.filter((step) => step === "readMessages")).toHaveLength(2);
  });

  test("with no active room, it reads the providers and the rooms", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    controller.start();
    core.listen();
    await flush();
    core.resolve("listRooms", []);
    core.resolve("listProviders", []);
    await flush();
    const resync = controller.resync();
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [summary()]);
    await resync;
    await flush();
    // The new room is active, and its snapshot is read.
    expect(core.calls("getRoom")).toEqual([[ROOM_ID]]);
  });
});

describe("start and stop (StrictMode runs the effect two times)", () => {
  test("start, stop, start: one set of reads, and each event once", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    const stopFirst = controller.start();
    stopFirst();
    controller.start();
    core.listen();
    await flush();
    expect(core.log.filter((step) => step === "listen")).toHaveLength(2);
    expect(core.unlistened).toBe(1);
    expect(core.activeListeners).toBe(1);
    expect(core.calls("appInfo")).toHaveLength(1);
    expect(core.calls("listProviders")).toHaveLength(1);
    expect(core.calls("listRooms")).toHaveLength(1);

    core.resolve("listRooms", [summary()]);
    await flush();
    expect(core.calls("getRoom")).toHaveLength(1);
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await flush();
    core.emit(activityEvent(activity("impl", "text", { text: "a" })));
    expect(controller.getState().room?.activity.impl?.text).toBe("a");
  });

  test("after stop, a read that ends leaves no new read (the live guard)", async () => {
    const h = new Harness(200);
    await h.startWithRoom(2);
    h.lose(2);
    h.commit({ deliver: true }); // 5: a gap, a read starts
    await flush();
    expect(h.pendingReads).toBe(1);
    h.lose(2);
    h.commit({ deliver: true }); // 8: held by the gate, a new gap after the read
    h.stopListening();
    await flush();
    expect(h.core.activeListeners).toBe(0);
    h.core.resolve("readMessages", h.truth.slice(2, 5));
    await flush();
    // The held event 8 sets stale, but no read starts after the stop.
    expect(h.state.room?.stale).toBe(true);
    expect(h.pendingReads).toBe(0);
  });

  test("after stop, an event that the listener still gets changes nothing", async () => {
    const core = new FakeCore();
    const listener: { handler: ((event: CoreEvent) => void) | null } = { handler: null };
    // A listener whose stop function does nothing, as when an event is already
    // on its way to the webview at the stop.
    const controller = createCoreController({
      ...core.api,
      onCoreEvent: (next) => {
        listener.handler = next;
        return Promise.resolve(() => undefined);
      },
    });
    const stop = controller.start();
    await flush();
    core.resolve("listRooms", [summary()]);
    await flush();
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", []);
    await flush();
    stop();
    const before = controller.getState();
    listener.handler?.(appended(message(1)));
    expect(controller.getState()).toBe(before);
  });
});

/** A state of the machine, made from a room with messages 1 to 2. */
type Setup = { name: string; make: (h: Harness) => Promise<void> };
/** An event of the machine. `when` tells if the event can occur in a state. */
type Step = {
  name: string;
  when: (h: Harness) => boolean;
  run: (h: Harness) => Promise<void> | void;
};

const SETUPS: Setup[] = [
  { name: "fresh, no read", make: async () => undefined },
  {
    name: "stale, a read waits",
    make: async (h) => {
      h.lose(4);
      h.commit({ deliver: true });
      await flush();
    },
  },
  {
    name: "stale, a full page answered, the next page waits",
    make: async (h) => {
      h.lose(6);
      h.commit({ deliver: true });
      await flush();
      h.answerRead();
      await flush();
    },
  },
  {
    name: "stale, the read failed",
    make: async (h) => {
      h.lose(2);
      h.commit({ deliver: true });
      await flush();
      h.failRead();
      await flush();
    },
  },
  {
    name: "events committed but not delivered",
    make: async (h) => {
      h.commit();
      h.commit();
    },
  },
];

const STEPS: Step[] = [
  { name: "a message in order", when: () => true, run: (h) => void h.commit({ deliver: true }) },
  {
    name: "a message after a gap",
    when: () => true,
    run: (h) => {
      h.lose(2);
      h.commit({ deliver: true });
    },
  },
  {
    name: "a message after a gap of more than a page",
    when: () => true,
    run: (h) => {
      h.lose(LIMIT * 2 + 1);
      h.commit({ deliver: true });
    },
  },
  {
    name: "a duplicate of a cached message",
    when: (h) => h.seqs().length > 0,
    run: (h) => {
      const last = h.state.room?.messages.at(-1);
      if (last !== undefined) {
        // The core sends the message again with `failedFor` (a failed delivery).
        h.failDelivery(last.seq);
        h.deliverAll();
      }
    },
  },
  {
    name: "an old message that the cache does not have",
    when: () => true,
    run: (h) => h.core.emit(appended(message(0))),
  },
  { name: "the read answers", when: (h) => h.pendingReads > 0, run: (h) => h.answerRead() },
  { name: "the read fails", when: (h) => h.pendingReads > 0, run: (h) => h.failRead() },
  { name: "Read again", when: () => true, run: (h) => void h.controller.reload() },
  {
    name: "a member change",
    when: () => true,
    run: (h) => h.core.emit(memberChanged(member("impl", { state: "running" }))),
  },
];

describe("each state with each event", () => {
  for (const setup of SETUPS) {
    for (const step of STEPS) {
      test(`${setup.name} + ${step.name}`, async () => {
        const h = new Harness();
        await h.startWithRoom(2);
        await setup.make(h);
        expectContiguous(h);
        if (!step.when(h)) {
          return;
        }
        await step.run(h);
        await flush();
        expectContiguous(h);
        // A stale cache always has a read that waits, a read that ends soon,
        // or an error with "Read again".
        if (h.state.room?.stale === true) {
          expect(h.pendingReads > 0 || h.state.readErrors.messages !== null).toBe(true);
        }
        await h.drain();
      });
    }
  }
});

/** A small seeded random generator, so that a failure can be run again. */
function random(seed: number): () => number {
  let value = seed >>> 0;
  return () => {
    value = (value + 0x6d2b79f5) >>> 0;
    let t = value;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * 150 seeds in 15 groups. Each group takes some milliseconds; the limit has a
 * wide margin. The odd seeds answer each read with the state at the time of
 * the call, as the real core does, so that a snapshot can be older than an
 * event that the gate holds. The even seeds answer with the state at the time
 * of the answer.
 */
const SEED_GROUPS = Array.from({ length: 15 }, (_, group) => group * 10 + 1);
/**
 * The room page sizes of the random test. With 200 a page holds each message
 * of a run; with 4 the snapshots keep older pages and read them again
 * (`refreshKept`, review round 2 of PR #126, P2-3).
 */
const PAGE_SIZES = [200, 4];
const RANDOM_GROUP_TIMEOUT_MS = 10_000;

/**
 * A re-read race: a message is lost, the next one shows the gap and starts a
 * re-read, then the first missing message changes. Its event and the answer
 * of the re-read come in a random order. Only the gate keeps the newer event
 * after the older page.
 */
async function rereadRace(h: Harness, next: () => number): Promise<void> {
  h.commit({ lost: true });
  h.commit({ deliver: true });
  await flush();
  const reread = h.core.calls("readMessages").find((call) => call[1] !== null);
  const first = reread?.[1];
  if (typeof first !== "number") {
    return;
  }
  h.failDelivery(first + 1);
  if (next() < 0.5) {
    h.deliverAll();
    await flush();
  }
  while (h.pendingReads > 0 && next() < 0.8) {
    h.answerRead();
    await flush();
  }
  h.deliverAll();
}

/**
 * Overlapping reads: a resync starts a room read, and a gap starts a re-read
 * of messages next to it. A member and some messages change. The answers and
 * the events then come in a random order.
 */
async function overlap(h: Harness, next: () => number): Promise<void> {
  h.resync();
  await flush();
  h.commit({ lost: true });
  h.commit({ deliver: true });
  await flush();
  for (let step = 0; step < 6; step += 1) {
    const pick = next();
    if (pick < 0.2) {
      h.changeMember();
    } else if (pick < 0.4) {
      const end = h.seqs().at(-1) ?? 1;
      h.failDelivery(Math.max(1, end - Math.floor(next() * 3) + 1));
    } else if (pick < 0.6) {
      h.deliverNext();
    } else {
      h.answerAny(next());
    }
    await flush();
    h.expectNoStepBack();
  }
}

/**
 * A lost change and its resync, while other reads hold the gate: a re-read
 * and a room read wait, a member event arrives and is held, then the next
 * change of the member is lost and its resync arrives. When every read is
 * answered, in a random order, the member must equal the model at once: a
 * held event older than the resync snapshot must not win over it.
 */
async function lostChange(h: Harness, next: () => number): Promise<void> {
  h.commit({ lost: true });
  h.commit({ deliver: true });
  await flush();
  h.resync();
  await flush();
  h.changeMember();
  h.deliverAll();
  await flush();
  h.changeMember(true);
  // A held event of a message, then a lost change of that message.
  const target = h.truth.length - 1;
  h.failDelivery(target);
  h.deliverAll();
  await flush();
  h.failDelivery(target, true);
  h.deliverAll();
  await flush();
  for (let round = 0; round < 50; round += 1) {
    if (!h.answerAny(next())) {
      break;
    }
    await flush();
    h.deliverAll();
    await flush();
  }
  expect(h.state.room?.members.impl).toEqual(h.members.impl);
  const shown = h.state.room?.messages.find((item) => item.seq === target);
  if (shown !== undefined) {
    expect(shown).toEqual(h.truth[target - 1]);
  }
}

/** One random run. Returns a trace of the steps for the failure text. */
async function randomRun(seed: number, pageSize: number): Promise<void> {
  const next = random(seed);
  const h = new Harness(LIMIT, seed % 2 === 1, pageSize);
  await h.startWithRoom(Math.floor(next() * (pageSize < 200 ? 12 : 4)));
  // Steps 0 to 39 lose any kind of event, with or without a resync. From
  // step 40 no change is lost with a resync: a step back of a value is then
  // never allowed (see `expectNoStepBack`), and the explicit resyncs and the
  // re-reads after a lost message give overlapping reads with no excuse.
  for (let op = 0; op < 120; op += 1) {
    const strict = op >= 40;
    const pick = next();
    const lost = next() < 0.2;
    // A re-read that waits, and the first message that its page holds.
    const reread = h.core.calls("readMessages").find((call) => call[1] !== null);
    if (pick < 0.18) {
      // A message. A lost one gives a resync in half of the cases (never
      // when strict); else only the next message shows the gap.
      h.commit({ lost: lost || (strict && next() < 0.2), marker: !strict && next() < 0.5 });
    } else if (pick < 0.32) {
      // A failed delivery: the core sends a message again with a new
      // `failedFor`. While a re-read waits, mostly the first message of its
      // page: the page holds the older value, and only the gate keeps the
      // newer event after the page. Else a message next to the end of the
      // cache, or any message.
      const end = h.seqs().at(-1) ?? 0;
      const first = reread?.[1];
      const near =
        typeof first === "number" && next() < 0.7 ? first + 1 : end - 1 + Math.floor(next() * 4);
      const seq = next() < 0.75 ? near : 1 + Math.floor(next() * h.truth.length);
      h.failDelivery(seq, lost && !strict);
      if (reread !== undefined && next() < 0.5) {
        // The event reaches the UI while the re-read still waits.
        h.deliverAll();
      }
    } else if (pick < 0.4) {
      h.changeMember(lost && !strict);
    } else if (pick < 0.43) {
      h.changeRoom(lost && !strict);
    } else if (pick < 0.58) {
      h.deliverNext();
    } else if (pick < 0.75) {
      h.answerAny(next());
    } else if (pick < 0.79) {
      if (h.pendingReads > 0) {
        h.failRead();
      } else if (h.core.calls("getRoom").length > 0) {
        h.failRoom();
      }
    } else if (pick < 0.82) {
      void h.controller.reload();
    } else if (pick < 0.86) {
      h.resync();
    } else if (pick < 0.9) {
      if (strict) {
        const motif = next();
        await (motif < 0.4
          ? rereadRace(h, next)
          : motif < 0.8
            ? overlap(h, next)
            : lostChange(h, next));
      }
    } else if (pick < 0.96) {
      // The user reads older messages. A snapshot then keeps them and reads them again.
      void h.controller.loadOlder().catch(() => undefined);
    }
    // The real `invoke` answers in its own task, so the callbacks of an
    // answer run before the next event or answer. Drain them before the checks.
    await flush();
    expectContiguous(h);
    h.expectNoStepBack();
  }
  // A lost message with no resync shows only when a later message arrives
  // (design 8.3). The core sends one more message, so that each loss shows.
  h.commit();
  await h.drain({ model: true });
}

test.each(PAGE_SIZES.flatMap((page) => SEED_GROUPS.map((first) => [page, first] as const)))(
  "random interleavings of events, lost events, resyncs, reads, failures and Read again, room page %i, seeds %i to +9",
  async (pageSize, firstSeed) => {
    for (let seed = firstSeed; seed < firstSeed + 10; seed += 1) {
      try {
        await randomRun(seed, pageSize);
      } catch (error) {
        throw new Error(`seed ${seed}: ${String(error)}`);
      }
    }
  },
  RANDOM_GROUP_TIMEOUT_MS,
);
