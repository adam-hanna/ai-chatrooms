// @vitest-environment node
// The state machine of the reads of the active room (the table at the top of
// controller.ts), tested with no React. A model of the core holds the true
// message log. Each test ends with `drain`, which delivers each event,
// answers each read and presses "Read again" until nothing waits, and then
// checks that the cache equals the true log.

import { describe, expect, test } from "vitest";
import type { MessageView } from "../bindings/MessageView";
import { type CoreController, createCoreController } from "./controller";
import { FakeCore, INFO } from "./fakeCore";
import {
  activity,
  activityEvent,
  appended,
  member,
  memberChanged,
  message,
  provider,
  ROOM_ID,
  roomChanged,
  snapshot,
  summary,
} from "./testing";

const LIMIT = 3;

function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

class Harness {
  readonly core = new FakeCore();
  readonly controller: CoreController;
  /** The true message log of the room. */
  readonly truth: MessageView[] = [];
  /** Committed messages whose event is not delivered yet, in order. */
  private inflight: MessageView[] = [];
  private stop: () => void = () => undefined;

  constructor(readLimit = LIMIT) {
    this.controller = createCoreController(this.core.api, { readLimit });
  }

  get state() {
    return this.controller.getState();
  }

  seqs(): number[] {
    return this.state.room?.messages.map((item) => item.seq) ?? [];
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
    this.core.resolve("listProviders", [provider("a")]);
    this.core.resolve("listRooms", [summary()]);
    await flush();
    this.answerRoom();
    await flush();
    expect(this.seqs()).toEqual(this.truth.map((item) => item.seq));
  }

  stopListening(): void {
    this.stop();
  }

  /** The core commits a message. Its event is delivered later, or never with `lost`. */
  commit(options: { lost?: boolean; deliver?: boolean } = {}): MessageView {
    const item = message(this.truth.length + 1);
    this.truth.push(item);
    if (options.lost !== true) {
      this.inflight.push(item);
    }
    if (options.deliver === true) {
      this.deliverAll();
    }
    return item;
  }

  /** Commits `count` messages and loses each event. */
  lose(count: number): void {
    for (let index = 0; index < count; index += 1) {
      this.commit({ lost: true });
    }
  }

  deliverNext(): boolean {
    const item = this.inflight.shift();
    if (item === undefined) {
      return false;
    }
    this.core.emit(appended(item));
    return true;
  }

  deliverAll(): void {
    while (this.deliverNext()) {
      // Each event in order.
    }
  }

  get pendingReads(): number {
    return this.core.calls("readMessages").length;
  }

  /** Answers the oldest `read_messages` call from the true log, as the store does. */
  answerRead(): void {
    const [, afterSeq, limit] = this.core.calls("readMessages")[0] ?? [];
    if (afterSeq === undefined || limit === undefined) {
      throw new Error("no read waits");
    }
    const max = limit ?? 200;
    const list =
      afterSeq === null
        ? this.truth.slice(-max)
        : this.truth.filter((item) => item.seq > afterSeq).slice(0, max);
    this.core.resolve("readMessages", list);
  }

  failRead(): void {
    this.core.reject("readMessages", { kind: "unavailable", message: "the hub stopped" });
  }

  /** Answers `get_room` and its `read_messages`. */
  answerRoom(): void {
    this.core.resolve("getRoom", snapshot());
    this.answerRead();
  }

  /** Delivers, answers and presses "Read again" until nothing waits. Then checks the cache. */
  async drain(): Promise<void> {
    for (let round = 0; round < 100; round += 1) {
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
      const errors = this.state.readErrors;
      if (errors.room !== null || errors.messages !== null) {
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
    });
    expect(this.seqs()).toEqual(this.truth.map((item) => item.seq));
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

  test("after stop, no read starts by itself", async () => {
    const h = new Harness(200);
    await h.startWithRoom(2);
    h.stopListening();
    await flush();
    expect(h.core.activeListeners).toBe(0);
    h.lose(1);
    h.commit({ deliver: true });
    await flush();
    expect(h.pendingReads).toBe(0);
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
        h.core.emit(appended({ ...last, failedFor: ["impl"] }));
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

test("random interleavings of events, lost events, reads, failures and Read again", async () => {
  for (let seed = 1; seed <= 150; seed += 1) {
    const next = random(seed);
    const h = new Harness();
    await h.startWithRoom(Math.floor(next() * 4));
    for (let op = 0; op < 40; op += 1) {
      const pick = next();
      if (pick < 0.3) {
        h.commit();
      } else if (pick < 0.4) {
        h.commit({ lost: true });
      } else if (pick < 0.6) {
        h.deliverNext();
      } else if (pick < 0.75) {
        if (h.pendingReads > 0) {
          h.answerRead();
        }
      } else if (pick < 0.82) {
        if (h.pendingReads > 0) {
          h.failRead();
        }
      } else if (pick < 0.88) {
        void h.controller.reload();
      } else {
        await flush();
      }
      expectContiguous(h);
    }
    // A lost event shows only when a later event arrives (design 8.3). The
    // core sends one more message, so that each loss shows.
    h.commit();
    try {
      await h.drain();
    } catch (error) {
      throw new Error(`seed ${seed}: ${String(error)}`);
    }
  }
});
