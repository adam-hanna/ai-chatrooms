// @vitest-environment node
// A random test of several rooms: `create_room`, resyncs (a focus of the
// window), lost state events with their resync, lost messages, answers in a
// random order at the time of the call or of the answer, failed reads and
// "Read again". It comes from review round 2 of PR #126 (variant B), and runs
// in four modes: the core commits a new room at the call of `create_room` or
// later, and the UI keeps the M1 rules (one `create_room` at a time, only
// with no room) or makes up to three rooms at the same time.

import { expect, test } from "vitest";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RoomEventView } from "../bindings/RoomEventView";
import type { RoomSummary } from "../bindings/RoomSummary";
import type { CoreEvent } from "../core/events";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import { type CoreApi, createCoreController } from "./controller";
import { AGENT_DEFAULTS, FakeCore, INFO } from "./fakeCore";
import { eventsMissing } from "./reducer";
import {
  appended,
  flushPromises,
  HUMAN,
  member,
  memberChanged,
  message,
  provider,
  providersChanged,
  roomChanged,
  summary,
} from "./testing";

const flush = flushPromises;

/** The mode of a run. */
type Mode = {
  /** The core commits the room after the call of `create_room`, at a later step. */
  lateCommit: boolean;
  /** The M1 rules: one `create_room` at a time, and only when no room shows. */
  m1: boolean;
};
type Room = { summary: RoomSummary; members: Record<string, MemberView>; messages: MessageView[] };
type Model = { rooms: Record<string, Room>; order: string[]; providers: ProviderStatus[] };
type Queued = { event: CoreEvent } | { resync: true; key: string; version: number };
type Kind = "readMessages" | "getRoom" | "listRooms" | "listProviders" | "createRoom";
const KINDS: Kind[] = ["readMessages", "getRoom", "listRooms", "listProviders", "createRoom"];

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

/** The value, or an error when it is missing: a fault of this harness. */
function defined<T>(value: T | undefined, what: string): T {
  if (value === undefined) {
    throw new Error(`the harness has no ${what}`);
  }
  return value;
}

function versionOf(text: string): number {
  return Number(/ v(\d+)$/.exec(text)?.[1] ?? "0");
}

function eventValue(event: CoreEvent): [string, string] | null {
  switch (event.name) {
    case "message://appended":
      return [`message ${event.payload.roomId} ${event.payload.seq}`, event.payload.body];
    case "member://changed":
      return [`member ${event.payload.id}`, event.payload.role];
    case "room://changed":
      return [`room ${event.payload.id}`, event.payload.name];
    case "providers://changed":
      return ["providers", event.payload[0]?.displayName ?? ""];
    default:
      return null;
  }
}

class HB {
  readonly core = new FakeCore();
  readonly controller;
  truth: Model = { rooms: {}, order: [], providers: [provider("a", { displayName: "P v0" })] };
  private inflight: Queued[] = [];
  private captured: Record<Kind, Model[]> = {
    readMessages: [],
    getRoom: [],
    listRooms: [],
    listProviders: [],
    createRoom: [],
  };
  private createdIds: string[] = [];
  private uncommitted: unknown[] = [];
  /** The core commits the oldest waiting create_room: the room exists, and its events go out. */
  commitCreate(): boolean {
    const index = this.createdIds.indexOf("");
    if (index < 0) return false;
    this.roomCount += 1;
    const id = `room-${this.roomCount}`;
    this.version += 1;
    const room: Room = {
      summary: summary({ id, name: `${id} v${this.version}` }),
      members: {
        [`${id}-human`]: { ...HUMAN, id: `${id}-human`, roomId: id },
        [`${id}-impl`]: member(`${id}-impl`, {
          roomId: id,
          state: "starting",
          role: `impl v${++this.version}`,
        }),
      },
      messages: [],
    };
    this.truth = {
      ...this.truth,
      rooms: { ...this.truth.rooms, [id]: room },
      order: [...this.truth.order, id],
    };
    this.createdIds[index] = id;
    this.captured.createRoom[index] = this.model();
    this.send(roomChanged(room.summary), false);
    for (const item of Object.values(room.members)) this.send(memberChanged(item), false);
    return true;
  }
  private version = 0;
  private roomCount = 0;
  private shown = new Map<string, number>();
  private heldMaybe: CoreEvent[] = [];
  private repairing = new Map<string, number>();

  constructor(
    readonly callTime: boolean,
    readonly mode: Mode,
    readonly next: () => number,
  ) {
    const api = this.core.api;
    const capture =
      <A extends unknown[], R>(kind: Kind, call: (...args: A) => Promise<R>) =>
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
        createRoom: (spec) => {
          if (this.mode.lateCommit) {
            this.uncommitted.push(spec);
            this.createdIds.push("");
            this.captured.createRoom.push(this.model());
            return api.createRoom(spec);
          }
          this.roomCount += 1;
          const id = `room-${this.roomCount}`;
          this.version += 1;
          const room: Room = {
            summary: summary({ id, name: `${id} v${this.version}` }),
            members: {
              [`${id}-human`]: { ...HUMAN, id: `${id}-human`, roomId: id },
              [`${id}-impl`]: member(`${id}-impl`, {
                roomId: id,
                state: "starting",
                role: `impl v${++this.version}`,
              }),
            },
            messages: [],
          };
          this.truth = {
            ...this.truth,
            rooms: { ...this.truth.rooms, [id]: room },
            order: [...this.truth.order, id],
          };
          this.createdIds.push(id);
          this.captured.createRoom.push(this.model());
          // The core sends the events of a new room (hub/actor.rs).
          this.send(roomChanged(room.summary), false);
          for (const item of Object.values(room.members)) {
            this.send(memberChanged(item), false);
          }
          return api.createRoom(spec);
        },
      },
      { readLimit: 3 },
    );
  }

  get state() {
    return this.controller.getState();
  }

  model(): Model {
    return {
      rooms: { ...this.truth.rooms },
      order: [...this.truth.order],
      providers: this.truth.providers,
    };
  }

  private send(event: CoreEvent, lost: boolean, marker = true): void {
    if (!lost) {
      this.inflight.push({ event });
    } else if (marker) {
      const value = eventValue(event);
      this.inflight.push({
        resync: true,
        key: value?.[0] ?? "",
        version: value === null ? 0 : versionOf(value[1]),
      });
    }
  }

  private setRoom(id: string, room: Room): void {
    this.truth = { ...this.truth, rooms: { ...this.truth.rooms, [id]: room } };
  }

  roomIds(): string[] {
    return this.truth.order;
  }

  pickRoom(): string | undefined {
    const ids = this.roomIds();
    if (ids.length === 0) return undefined;
    // Mostly the active room.
    const active = this.state.activeRoomId;
    if (active !== null && this.next() < 0.7 && this.truth.rooms[active] !== undefined)
      return active;
    return ids[Math.floor(this.next() * ids.length)];
  }

  commit(lost: boolean, marker: boolean): void {
    const id = this.pickRoom();
    if (id === undefined) return;
    const room = defined(this.truth.rooms[id], `room ${id}`);
    const item = message(room.messages.length + 1, { roomId: id });
    // The summary of the core holds the last `seq` (M2: the unread count).
    this.setRoom(id, {
      ...room,
      summary: { ...room.summary, lastSeq: item.seq },
      messages: [...room.messages, item],
    });
    this.send(appended(item), lost, marker);
  }

  failDelivery(lost: boolean): void {
    const id = this.pickRoom();
    if (id === undefined) return;
    const room = defined(this.truth.rooms[id], `room ${id}`);
    if (room.messages.length === 0) return;
    const index = Math.floor(this.next() * room.messages.length);
    const current = defined(room.messages[index], "message");
    this.version += 1;
    const item = {
      ...current,
      body: `message ${current.seq} v${this.version}`,
      failedFor: current.failedFor.length > 0 ? [] : ["impl"],
    };
    const list = room.messages.slice();
    list[index] = item;
    this.setRoom(id, { ...room, messages: list });
    this.send(appended(item), lost);
  }

  changeMember(lost: boolean): void {
    const id = this.pickRoom();
    if (id === undefined) return;
    const room = defined(this.truth.rooms[id], `room ${id}`);
    const key = `${id}-impl`;
    const current = defined(room.members[key], key);
    this.version += 1;
    const next = {
      ...current,
      state: current.state === "idle" ? ("running" as const) : ("idle" as const),
      role: `impl v${this.version}`,
    };
    this.setRoom(id, { ...room, members: { ...room.members, [key]: next } });
    this.send(memberChanged(next), lost);
  }

  changeRoom(lost: boolean): void {
    const id = this.pickRoom();
    if (id === undefined) return;
    const room = defined(this.truth.rooms[id], `room ${id}`);
    this.version += 1;
    const next = summary({
      ...room.summary,
      state: room.summary.state === "running" ? "paused" : "running",
      name: `${id} v${this.version}`,
    });
    this.setRoom(id, { ...room, summary: next });
    this.send(roomChanged(next), lost);
  }

  changeProviders(lost: boolean): void {
    this.version += 1;
    this.truth = {
      ...this.truth,
      providers: [provider("a", { displayName: `P v${this.version}` })],
    };
    this.send(providersChanged(this.truth.providers), lost);
  }

  private reading(): boolean {
    return KINDS.some((kind) => this.core.calls(kind).length > 0);
  }

  deliverNext(): boolean {
    const item = this.inflight.shift();
    if (item === undefined) return false;
    if ("event" in item && this.reading()) this.heldMaybe.push(item.event);
    if (!("event" in item)) {
      this.repairing.set(item.key, Math.max(this.repairing.get(item.key) ?? 0, item.version));
    }
    this.core.emit("event" in item ? item.event : { name: "core://resync", payload: { lost: 1 } });
    return true;
  }

  deliverAll(): void {
    while (this.deliverNext()) {
      // in order
    }
  }

  private coming(): Map<string, number> {
    const result = new Map<string, number>();
    const note = (event: CoreEvent) => {
      const value = eventValue(event);
      if (value !== null) {
        result.set(value[0], Math.max(result.get(value[0]) ?? 0, versionOf(value[1])));
      }
    };
    for (const event of this.heldMaybe) note(event);
    for (const item of this.inflight) if ("event" in item) note(item.event);
    return result;
  }

  expectNoStepBack(): void {
    const room = this.state.room;
    const active = this.state.activeRoomId;
    const values: [string, string][] = (room?.messages ?? []).map((item) => [
      `message ${active} ${item.seq}`,
      item.body,
    ]);
    for (const item of Object.values(room?.members ?? {}))
      values.push([`member ${item.id}`, item.role]);
    for (const item of Object.values(this.state.rooms)) values.push([`room ${item.id}`, item.name]);
    if (this.state.providers !== null && this.state.providers !== undefined) {
      const first = this.state.providers[0];
      if (first !== undefined) values.push(["providers", first.displayName]);
    }
    const coming = this.coming();
    const repair = new Map(this.repairing);
    for (const item of this.inflight) {
      if (!("event" in item))
        repair.set(item.key, Math.max(repair.get(item.key) ?? 0, item.version));
    }
    if (!this.reading()) {
      this.heldMaybe = [];
      this.repairing.clear();
    }
    for (const [key, text] of values) {
      const version = versionOf(text);
      const before = this.shown.get(key) ?? 0;
      if (version < before && (repair.get(key) ?? 0) < before) {
        expect(
          coming.get(key) ?? 0,
          `${key} went back from v${before} to v${version}`,
        ).toBeGreaterThanOrEqual(before);
        continue;
      }
      this.shown.set(key, version);
    }
  }

  private take(kind: Kind, index: number): Model {
    const [at] = this.captured[kind].splice(index, 1);
    return this.callTime && at !== undefined ? at : this.model();
  }

  answerReadAt(index: number): void {
    const [roomId, afterSeq, limit] = this.core.calls("readMessages")[index] ?? [];
    if (roomId === undefined || afterSeq === undefined || limit === undefined)
      throw new Error("no read");
    const log = this.take("readMessages", index).rooms[roomId]?.messages ?? [];
    const max = limit ?? 200;
    const list =
      afterSeq === null ? log.slice(-max) : log.filter((item) => item.seq > afterSeq).slice(0, max);
    this.core.resolveAt("readMessages", index, list);
  }

  answerRoomAt(index: number): void {
    const [roomId] = this.core.calls("getRoom")[index] ?? [];
    if (roomId === undefined) throw new Error("no getRoom");
    const at = this.take("getRoom", index).rooms[roomId];
    if (at === undefined) throw new Error(`no room ${roomId} in the model`);
    this.core.resolveAt("getRoom", index, { room: at.summary, members: Object.values(at.members) });
    const own = this.core
      .calls("readMessages")
      .findIndex((call) => call[0] === roomId && call[1] === null);
    if (own >= 0 && this.next() < 0.7) this.answerReadAt(own);
  }

  answerCreateAt(index: number): void {
    if (this.createdIds[index] === "") {
      this.commitCreate();
      return;
    }
    const id = defined(this.createdIds.splice(index, 1)[0], "created room");
    const at = defined(this.take("createRoom", index).rooms[id], `room ${id}`);
    this.core.resolveAt("createRoom", index, {
      room: at.summary,
      members: Object.values(at.members),
    });
  }

  answerRooms(): void {
    const at = this.take("listRooms", 0);
    this.core.resolve(
      "listRooms",
      at.order.map((id) => defined(at.rooms[id], `room ${id}`).summary),
    );
  }

  answerProviders(): void {
    this.core.resolve("listProviders", this.take("listProviders", 0).providers);
  }

  failAny(pick: number): boolean {
    // A failed create_room makes no room in the core; the model made it at the call, so never fail it here.
    const kinds = KINDS.filter((kind) => kind !== "createRoom" && this.core.calls(kind).length > 0);
    const kind = kinds[Math.floor(pick * kinds.length)];
    if (kind === undefined) return false;
    const index = Math.floor(this.next() * this.core.calls(kind).length);
    this.captured[kind].splice(index, 1);
    this.core.rejectAt(kind, index, { kind: "unavailable", message: "busy" });
    return true;
  }

  lastAnswered: Kind | undefined;
  answerAny(pick: number): boolean {
    const kinds = KINDS.filter((kind) => this.core.calls(kind).length > 0);
    const kind = kinds[Math.floor(pick * kinds.length)];
    this.lastAnswered = kind;
    if (kind === undefined) return false;
    const index = Math.floor(this.next() * this.core.calls(kind).length);
    switch (kind) {
      case "readMessages":
        this.answerReadAt(index);
        return true;
      case "getRoom":
        this.answerRoomAt(index);
        return true;
      case "createRoom":
        this.answerCreateAt(index);
        return true;
      case "listRooms":
        this.answerRooms();
        return true;
      case "listProviders":
        this.answerProviders();
        return true;
    }
  }

  async settleAll(): Promise<void> {
    await this.drain(false);
    // A lost event of the newest message with no resync shows at the next
    // event (design 8.3): one more message in each room. For the active room
    // it shows the gap; for another room it raises `lastSeq` (M2 unread).
    for (const id of this.truth.order) {
      const room = defined(this.truth.rooms[id], `room ${id}`);
      const item = message(room.messages.length + 1, { roomId: id });
      this.truth = {
        ...this.truth,
        rooms: {
          ...this.truth.rooms,
          [id]: {
            ...room,
            summary: { ...room.summary, lastSeq: item.seq },
            messages: [...room.messages, item],
          },
        },
      };
      this.core.emit(appended(item));
    }
    await this.drain(true);
  }

  async drain(check = true): Promise<void> {
    for (let round = 0; round < 400; round += 1) {
      await flush();
      this.deliverAll();
      await flush();
      if (this.core.calls("createRoom").length > 0) {
        this.answerCreateAt(0);
        await flush();
        this.deliverAll();
        continue;
      }
      if (this.core.calls("getRoom").length > 0) {
        this.answerRoomAt(0);
        continue;
      }
      if (this.core.calls("readMessages").length > 0) {
        this.answerReadAt(0);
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
      if (Object.values(this.state.readErrors).some((error) => error !== null)) {
        void this.controller.reload();
        continue;
      }
      break;
    }
    if (!check) return;
    for (const kind of KINDS) expect(this.core.calls(kind), kind).toEqual([]);
    expect(this.state.readErrors).toEqual({
      providers: null,
      rooms: null,
      room: null,
      messages: null,
      templates: null,
      approvals: null,
      agentDefaults: null,
    });
    expect(this.state.providers).toEqual(this.truth.providers);
    const active = this.state.activeRoomId;
    if (this.truth.order.length > 0) {
      expect(active).not.toBeNull();
    }
    for (const id of this.truth.order) {
      expect(this.state.rooms[id], `summary of ${id}`).toEqual(
        defined(this.truth.rooms[id], `room ${id}`).summary,
      );
    }
    if (active !== null) {
      const room = defined(this.truth.rooms[active], `room ${active}`);
      expect(this.state.room?.stale).toBe(false);
      expect(this.state.room?.members, `members of ${active}`).toEqual(room.members);
      expect(this.state.room?.messages, `messages of ${active}`).toEqual(room.messages);
    }
  }

  async start(): Promise<void> {
    this.controller.start();
    this.core.listen();
    await flush();
    this.core.resolve("appInfo", INFO);
  }
}

async function run(seed: number, mode: Mode): Promise<string[]> {
  const next = random(seed);
  const h = new HB(seed % 2 === 1, mode, next);
  const trace: string[] = [];
  await h.start();
  const focusRate = seed % 3 === 0 ? 0.01 : 0.07;
  for (let op = 0; op < 150; op += 1) {
    const strict = op >= 50;
    const before = h.state.activeRoomId;
    h.lastAnswered = undefined;
    if (op % 30 === 29) {
      await h.settleAll();
      trace.push("drain");
      continue;
    }
    const pick = next();
    const lost = next() < 0.2 && !strict;
    let name = "";
    if (pick < 0.08) {
      if (
        mode.m1
          ? h.state.activeRoomId === null && h.core.calls("createRoom").length === 0
          : h.roomIds().length < 3
      ) {
        name = "createRoom";
        void h.controller
          .createRoom({
            fullAuto: false,
            name: "R",
            brief: "",
            repoPath: "/x",
            agents: [],
            baseBranch: null,
            settings: DEFAULT_ROOM_SETTINGS,
            moderator: null,
          })
          .catch(() => undefined);
      }
    } else if (pick < 0.18) {
      name = `commit lost=${lost}`;
      h.commit(lost, next() < 0.5);
    } else if (pick < 0.26) {
      name = `failDelivery lost=${lost}`;
      h.failDelivery(lost);
    } else if (pick < 0.36) {
      name = `changeMember lost=${lost}`;
      h.changeMember(lost);
    } else if (pick < 0.42) {
      name = `changeRoom lost=${lost}`;
      h.changeRoom(lost);
    } else if (pick < 0.45) {
      name = `changeProviders lost=${lost}`;
      h.changeProviders(lost);
    } else if (pick < 0.6) {
      name = "deliverNext";
      h.deliverNext();
    } else if (pick < 0.8) {
      name = "answerAny";
      h.answerAny(next());
    } else if (pick < 0.84) {
      name = "failAny";
      h.failAny(next());
    } else if (pick < 0.87) {
      name = "reload";
      void h.controller.reload();
    } else if (pick < 0.87 + focusRate) {
      name = "focus";
      void h.controller.resync();
    } else if (pick < 0.97) {
      name = "refreshProviders";
      void h.controller.refreshProviders().catch(() => undefined);
    }
    trace.push(name);
    await flush();
    const after = h.state.activeRoomId;
    if (before !== null && after !== before && h.lastAnswered !== "createRoom") {
      throw new Error(
        `the active room changed from ${before} to ${after} at ${name} (${h.lastAnswered})`,
      );
    }
    h.expectNoStepBack();
  }
  await h.settleAll();
  return trace;
}

const MODES: [string, Mode][] = [
  ["M1, commit at the call", { lateCommit: false, m1: true }],
  ["M1, commit later", { lateCommit: true, m1: true }],
  ["three rooms, commit at the call", { lateCommit: false, m1: false }],
  ["three rooms, commit later", { lateCommit: true, m1: false }],
];
/** 40 seeds in each mode, in groups of 10. Each group takes some 100 ms. */
const GROUPS = MODES.flatMap(([name, mode]) =>
  [1, 11, 21, 31].map((first) => [name, first, mode] as const),
);

test.each(GROUPS)(
  "several rooms (%s), seeds %i to +9",
  async (_, firstSeed, mode) => {
    for (let seed = firstSeed; seed < firstSeed + 10; seed += 1) {
      try {
        await run(seed, mode);
      } catch (error) {
        throw new Error(`seed ${seed}: ${String(error)}`);
      }
    }
  },
  30_000,
);

// ---- Switches of the room, room events and mark_room_read (M2, PR #252) ----
//
// A second random test, from the review of PR #252. Three rooms. Each step is
// a message or a room event in a random room, a switch of the room, a
// resync, the wizard, or the answer of a random waiting call. 5% of the
// events are lost, with a later `core://resync`. The model of the hub runs
// `mark_room_read`: it moves `readSeq` and sends `room://changed`. After each
// step: `lastSeq` and `readSeq` never go back, the cache holds only the
// active room, and its events are in `id` order with no duplicate. Each
// `mark_room_read` is for the room that shows, with a `seq` that its cache
// holds, and its chat shows (a step can hide the chat behind the view
// "Agents" and show it again). At the end: the cache equals the truth of the active room (messages
// and events), each summary equals the truth, and the active room is read.
//
// The paged mode (#260): the core gives pages of 4 messages and the controller
// reads pages of 3 room events, and a step can be "Load older messages". At
// the end, the cache holds the newest messages and room events of the active
// room with no gap, and each room event that the timeline can show.

type SwitchRoom = { summary: RoomSummary; messages: MessageView[]; events: RoomEventView[] };
type SwitchTruth = Record<string, SwitchRoom>;
type SwitchCall = {
  name:
    | "listProviders"
    | "listRooms"
    | "getRoom"
    | "readMessages"
    | "readRoomEvents"
    | "markRoomRead";
  args: unknown[];
  truth: SwitchTruth;
  resolve: (value: unknown) => void;
};
const SWITCH_IDS = ["r1", "r2", "r3"];

/** The page sizes of the paged mode. */
const PAGED = { messages: 4, events: 3 };

async function runSwitches(
  seed: number,
  answerAtCall: boolean,
  paged = false,
  lossless = false,
): Promise<string[]> {
  const coreLimit = paged ? PAGED.messages : 200;
  const next = random(seed);
  const pick = <T>(list: T[]): T => defined(list[Math.floor(next() * list.length)], "item");
  let eventId = 0;
  const truth: SwitchTruth = {};
  SWITCH_IDS.forEach((id, index) => {
    const list = Array.from({ length: 2 + index }, (_, i) => message(i + 1, { roomId: id }));
    truth[id] = {
      summary: summary({ id, name: id, createdAt: index + 1, lastSeq: list.length }),
      messages: list,
      events: [],
    };
  });
  const room = (t: SwitchTruth, id: string) => defined(t[id], `room ${id}`);
  const waiting: SwitchCall[] = [];
  const problems: string[] = [];
  /** The listener of the controller (a holder: the callbacks set it). */
  const core: { handler: ((event: CoreEvent) => void) | null } = { handler: null };
  /** The room whose chat is behind the view "Agents". */
  let hidden: string | null = null;
  let lostPending = false;
  /** An event was lost in this run. Until then, the cache has no gap at each step. */
  let lostEver = false;

  function ask(name: SwitchCall["name"], ...args: unknown[]): Promise<never> {
    return new Promise((resolve) => {
      waiting.push({ name, args, truth: structuredClone(truth), resolve: resolve as never });
    });
  }
  const unused = () => Promise.reject(new Error("not used in this test"));
  const api: CoreApi = {
    appInfo: () => Promise.resolve(INFO),
    listProviders: () => ask("listProviders"),
    listRooms: () => ask("listRooms"),
    createRoom: unused,
    getRoom: (id) => ask("getRoom", id),
    readMessages: (id, after, limit) => ask("readMessages", id, after, limit),
    postMessage: unused,
    retryMember: unused,
    onCoreEvent: (h) => {
      core.handler = h;
      return Promise.resolve(() => undefined);
    },
    readRoomEvents: (id, after, before, limit) => ask("readRoomEvents", id, after, before, limit),
    markRoomRead: (id, seq) => {
      const state = controller.getState();
      if (
        state.activeRoomId !== id ||
        state.view !== "room" ||
        (state.room?.messages.at(-1)?.seq ?? 0) < seq
      ) {
        problems.push(`markRoomRead(${id}, ${seq}) for a room that does not show it`);
      }
      if (hidden === id) {
        problems.push(`markRoomRead(${id}, ${seq}) while its chat does not show`);
      }
      return ask("markRoomRead", id, seq);
    },
    setRoomState: unused,
    updateRoom: unused,
    setRoomFullAuto: unused,
    addMember: unused,
    removeMember: unused,
    setModerator: unused,
    decideMessage: unused,
    continueMessage: unused,
    answerClose: unused,
    listTemplates: () => Promise.resolve([]),
    getTemplate: unused,
    saveTemplate: unused,
    deleteTemplate: unused,
    importTemplateFile: unused,
    exportTemplateFile: unused,
    roomTemplate: unused,
    inspectRepo: unused,
    worktreeStatus: unused,
    deleteWorktree: unused,
    listModels: unused,
    listApprovals: () => Promise.resolve([]),
    answerApproval: unused,
    listApprovalRules: unused,
    revokeApprovalRule: unused,
    compactMember: unused,
    restartMember: unused,
    stopTurn: unused,
    startFresh: unused,
    editMember: unused,
    getMemberSettings: unused,
    listSessions: unused,
    describeSession: unused,
    getAgentDefaults: () => Promise.resolve(AGENT_DEFAULTS),
    setAgentDefaults: unused,
    // M4: the settings page does not open in this test.
    chooseCliPath: unused,
    clearCliPath: unused,
    getProviderSettings: unused,
    setApiKeyFallback: unused,
    getRoomDefaults: unused,
    setRoomDefaults: unused,
    getNotificationSettings: unused,
    setNotificationSettings: unused,
    sendTestNotification: unused,
    getDataInfo: unused,
    revealDataDir: unused,
    exportRoom: unused,
    deleteRoom: unused,
    getRepoTrust: unused,
    setRepoTrust: unused,
    // The updater: a failed read changes nothing.
    getUpdateStatus: unused,
    deleteDatabaseCopies: unused,
  };

  /** The core sends an event, or loses it (with a resync later) when `lossy`. */
  function send(event: CoreEvent, lossy: boolean): void {
    if (lossy && !lossless && next() < 0.05) {
      lostPending = true;
      lostEver = true;
      return;
    }
    core.handler?.(event);
  }

  function answer(index: number, lossy: boolean): void {
    const [call] = waiting.splice(index, 1);
    if (call === undefined) return;
    const t = answerAtCall ? call.truth : truth;
    switch (call.name) {
      case "listProviders":
        call.resolve([provider("a")]);
        return;
      case "listRooms":
        call.resolve(SWITCH_IDS.map((id) => room(t, id).summary));
        return;
      case "getRoom": {
        const id = call.args[0] as string;
        call.resolve({ room: room(t, id).summary, members: [{ ...HUMAN, roomId: id }] });
        return;
      }
      case "readMessages": {
        const [id, after, limit] = call.args as [string, number | null, number | null];
        const all = room(t, id).messages;
        call.resolve(
          after === null
            ? all.slice(-(limit ?? coreLimit))
            : all.filter((item) => item.seq > after).slice(0, limit ?? coreLimit),
        );
        return;
      }
      case "readRoomEvents": {
        const [id, after, before, limit] = call.args as [
          string,
          number | null,
          number | null,
          number | null,
        ];
        const all = room(t, id).events;
        const count = Math.min(limit ?? 200, 200);
        call.resolve(
          after !== null
            ? all.filter((item) => item.id > after).slice(0, count)
            : all.filter((item) => before === null || item.id < before).slice(-count),
        );
        return;
      }
      case "markRoomRead": {
        // The hub runs it at the answer.
        const [id, seq] = call.args as [string, number];
        const current = room(truth, id);
        const target = Math.min(seq, current.summary.lastSeq);
        if (target > current.summary.readSeq) {
          current.summary = { ...current.summary, readSeq: target };
          send(roomChanged(current.summary), lossy);
        }
        call.resolve(undefined);
        return;
      }
    }
  }

  const controller = createCoreController(api, {
    markReadIntervalMs: 0,
    canSee: () => true,
    ...(paged ? { readLimit: PAGED.messages, eventLimit: PAGED.events, keepOlderPages: 1 } : {}),
  });
  controller.start();
  await flush();
  const lastSeen: Record<string, number> = {};
  const readSeen: Record<string, number> = {};
  for (let step = 0; step < 120; step += 1) {
    const r = next();
    if (r < 0.2) {
      const current = room(truth, pick(SWITCH_IDS));
      const item = message(current.messages.length + 1, { roomId: current.summary.id });
      current.messages.push(item);
      current.summary = { ...current.summary, lastSeq: item.seq };
      send(appended(item), true);
    } else if (r < 0.32) {
      const current = room(truth, pick(SWITCH_IDS));
      eventId += 1;
      const event: RoomEventView = {
        id: eventId,
        roomId: current.summary.id,
        atSeq: current.summary.lastSeq,
        kind: { type: "resumed" },
        createdAt: eventId,
      };
      current.events.push(event);
      send({ name: "room://event", payload: event }, true);
    } else if (r < 0.42) {
      const id = pick(SWITCH_IDS);
      if (id !== controller.getState().activeRoomId) {
        controller.selectRoom(id);
        // The view of another room starts with its chat.
        hidden = null;
        controller.setChatShown(id, true);
      }
    } else if (r < 0.46) {
      void controller.resync();
    } else if (r < 0.49) {
      if (controller.getState().view === "room") controller.openWizard();
      else controller.closeWizard();
    } else if (paged && r < 0.55) {
      controller.loadOlder().catch((error: unknown) => {
        problems.push(`step ${step}: loadOlder failed: ${String(error)}`);
      });
    } else if (r < 0.9 && waiting.length > 0) {
      answer(Math.floor(next() * waiting.length), true);
    } else if (r > 0.94) {
      const { activeRoomId, room: cache, view } = controller.getState();
      if (activeRoomId !== null && cache !== null && view === "room") {
        const show: boolean = hidden !== null;
        hidden = show ? null : activeRoomId;
        controller.setChatShown(activeRoomId, show);
      }
    }
    if (lostPending && next() < 0.5) {
      lostPending = false;
      core.handler?.({ name: "core://resync", payload: { lost: 1 } });
    }
    await flush();
    const state = controller.getState();
    for (const id of SWITCH_IDS) {
      const value = state.rooms[id];
      if (value === undefined) continue;
      if (value.lastSeq < (lastSeen[id] ?? 0))
        problems.push(`step ${step}: lastSeq of ${id} went back`);
      if (value.readSeq < (readSeen[id] ?? 0))
        problems.push(`step ${step}: readSeq of ${id} went back`);
      lastSeen[id] = value.lastSeq;
      readSeen[id] = value.readSeq;
    }
    if (state.room !== null) {
      const ids = state.room.events.map((item) => item.id);
      if (!lostEver && state.activeRoomId !== null && ids.length > 0) {
        // No gap: the cache holds each event of the truth between its first
        // and its last event.
        const truthIds = room(truth, state.activeRoomId).events.map((item) => item.id);
        const from = truthIds.indexOf(ids[0] ?? -1);
        const want = from < 0 ? [] : truthIds.slice(from, from + ids.length);
        if (want.join() !== ids.join()) {
          problems.push(`step ${step}: a gap in the events: ${ids} (truth ${truthIds})`);
        }
      }
      if (ids.some((id, index) => index > 0 && id <= (ids[index - 1] ?? 0))) {
        problems.push(`step ${step}: events not in id order: ${ids}`);
      }
      if (state.room.events.some((item) => item.roomId !== state.activeRoomId)) {
        problems.push(`step ${step}: an event of another room`);
      }
      if (state.room.messages.some((item) => item.roomId !== state.activeRoomId)) {
        problems.push(`step ${step}: a message of another room`);
      }
    }
  }
  // The drain: no more losses. Deliver the resync of a loss, show the room,
  // answer each call, then one more resync so that "answer at the call" ends
  // on the truth.
  if (lostPending) {
    lostPending = false;
    core.handler?.({ name: "core://resync", payload: { lost: 1 } });
  }
  controller.closeWizard();
  hidden = null;
  controller.setChatShown(controller.getState().activeRoomId ?? "", true);
  for (const last of [false, true]) {
    if (last) void controller.resync();
    for (let round = 0; round < 50; round += 1) {
      while (waiting.length > 0) answer(0, false);
      await flush();
    }
  }
  const state = controller.getState();
  for (const id of SWITCH_IDS) {
    const want = room(truth, id).summary;
    if (state.rooms[id]?.lastSeq !== want.lastSeq) problems.push(`end: lastSeq of ${id}`);
    if (state.rooms[id]?.readSeq !== want.readSeq) problems.push(`end: readSeq of ${id}`);
  }
  const active = state.activeRoomId;
  if (active !== null) {
    const want = room(truth, active);
    const cache = defined(state.room ?? undefined, "the cache of the active room");
    if (paged) {
      // The newest messages and room events with no gap, and each room event
      // that the timeline can show.
      expect(cache.messages.length, `messages of ${active}`).toBeGreaterThanOrEqual(
        Math.min(PAGED.messages, want.messages.length),
      );
      expect(cache.messages, `messages of ${active}`).toEqual(
        want.messages.slice(want.messages.length - cache.messages.length),
      );
      expect(cache.events, `events of ${active}`).toEqual(
        want.events.slice(want.events.length - cache.events.length),
      );
      const from = (cache.messages[0]?.seq ?? 1) - 1;
      const shown = want.events.filter((item) => item.atSeq >= from);
      expect(
        cache.events.filter((item) => item.atSeq >= from),
        `shown events of ${active}`,
      ).toEqual(shown);
      expect(eventsMissing(cache), `events missing in ${active}`).toBe(false);
      if (cache.eventsFromStart) {
        expect(cache.events, `all events of ${active}`).toEqual(want.events);
      }
    } else {
      expect(cache.messages, `messages of ${active}`).toEqual(want.messages);
      expect(cache.events, `events of ${active}`).toEqual(want.events);
    }
    if (want.summary.readSeq !== want.summary.lastSeq) {
      problems.push(`end: the active room ${active} is not read`);
    }
  }
  return problems;
}

test.each([
  ["at the answer", false, false, false],
  ["at the call", true, false, false],
  ["at the answer, paged", false, true, false],
  ["at the call, paged", true, true, false],
  ["at the answer, paged, no loss", false, true, true],
  ["at the call, paged, no loss", true, true, true],
])(
  "switches of the room, room events and mark_room_read, answers %s, seeds 1 to 200",
  async (_, atCall, paged, lossless) => {
    for (let seed = 1; seed <= 200; seed += 1) {
      let problems: string[];
      try {
        problems = await runSwitches(seed, atCall, paged, lossless);
      } catch (error) {
        throw new Error(`seed ${seed}: ${String(error)}`);
      }
      expect(problems, `seed ${seed}`).toEqual([]);
    }
  },
  30_000,
);
