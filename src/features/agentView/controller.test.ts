// The controller of the agent view (#459, docs/design-agent-view.md,
// sections 3.3 and 4.2): listen first, then read; one read at a time; the
// live follow that does not miss a turn.

import { describe, expect, test } from "vitest";
import type { ActivityEvent } from "../../bindings/ActivityEvent";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { CoreError } from "../../core/errors";
import { ROOM_EVENTS_LIMIT } from "../../state/controller";
import { activity, flushPromises, member, ROOM_ID, turn } from "../../state/testing";
import { createHistoryController, EVENT_PAGE, type HistoryController } from "./controller";
import { FOLLOW_PAGE, PAGE_LIMIT } from "./state";
import { FakeAgentCore, header, MEMBER_ID, roomEvent, row, textRow, thinkingRow } from "./testing";
import { partOf } from "./turnRows";

const moderationRs: string =
  Object.values(
    import.meta.glob<string>("../../../src-tauri/src/commands/moderation.rs", {
      query: "?raw",
      import: "default",
      eager: true,
    }),
  )[0] ?? "";

/** A controller that listens and has its first header and page. */
async function started(
  first = [turn("t1", { events: [textRow(0, "a")] })],
): Promise<{ core: FakeAgentCore; controller: HistoryController; stop: () => void }> {
  const core = new FakeAgentCore();
  const controller = createHistoryController(MEMBER_ID, core.api);
  const stop = controller.start();
  core.listen();
  await flushPromises();
  core.answer("getAgent", header());
  await flushPromises();
  core.answer("readTranscript", first);
  await flushPromises();
  return { core, controller, stop };
}

function ids(controller: HistoryController): string[] {
  return controller.getState().turns.map((item) => item.id);
}

describe("the start", () => {
  test("listens first, then reads the header, then the newest page of 50 turns", async () => {
    const core = new FakeAgentCore();
    const controller = createHistoryController(MEMBER_ID, core.api);
    controller.start();
    await flushPromises();
    // No read before the listeners exist.
    expect(core.log).toEqual(["listen"]);
    core.listen();
    await flushPromises();
    expect(core.log).toEqual(["listen", "getAgent"]);
    core.answer("getAgent", header());
    await flushPromises();
    expect(core.waiting).toEqual([{ name: "readTranscript", args: [MEMBER_ID, null, PAGE_LIMIT] }]);
    core.answer("readTranscript", [turn("t1"), turn("t2")]);
    await flushPromises();
    expect(ids(controller)).toEqual(["t1", "t2"]);
    expect(controller.getState().fromStart).toBe(true);
    expect(controller.getState().header?.roomName).toBe("Review loop");
  });

  test("an event of the member during the header read applies after the answer", async () => {
    const core = new FakeAgentCore();
    const controller = createHistoryController(MEMBER_ID, core.api);
    controller.start();
    core.listen();
    await flushPromises();
    const newer = member(MEMBER_ID, { name: "impl", state: "running" });
    core.emit({ name: "member://changed", payload: newer });
    core.answer("getAgent", header());
    await flushPromises();
    expect(controller.getState().header?.member.state).toBe("running");
  });

  test("a stop before the listeners exist removes them and reads nothing", async () => {
    const core = new FakeAgentCore();
    const controller = createHistoryController(MEMBER_ID, core.api);
    const stop = controller.start();
    stop();
    core.listen();
    await flushPromises();
    expect(core.log).toEqual(["listen", "unlisten"]);
  });
});

/**
 * A model of the supervisor and of the two lanes to the UI. The agent writes
 * its text and its thinking in words that are all different, and it calls
 * tools. The row of a part is in the store before the next activity goes out.
 * The activities come later, in their order. The answer of a read is the store
 * at any time between the call and the answer.
 *
 * `late` (#493): the view opens after the agent wrote for some time, so the
 * activities before it are lost. The core sends the open part when the view
 * asks.
 */
async function streamRun(seed: number, late: boolean): Promise<void> {
  let value = seed;
  const next = () => {
    value = (value * 1_103_515_245 + 12_345) % 2_147_483_648;
    return value / 2_147_483_648;
  };
  const rows: TranscriptEvent[] = [];
  const events: ActivityEvent[] = [];
  let open: { kind: "text" | "thinking"; text: string } | null = null;
  let words = 0;
  let answer: TranscriptTurn | null = null;
  const flush = () => {
    if (open !== null && (open.kind === "text" || open.text.trim().length > 0)) {
      rows.push(row(rows.length, open.kind, { text: open.text }));
    }
    open = null;
  };
  const write = () => {
    const r = next();
    if (r < 0.15) {
      flush();
      rows.push(row(rows.length, "tool_call", { id: `c${rows.length}`, name: "Bash", input: {} }));
      events.push(activity(MEMBER_ID, "tool_call", { turnId: "t1" }));
      return;
    }
    const kind = r < 0.55 ? "text" : "thinking";
    if (open?.kind !== kind) flush();
    // At times the thinking has no visible character.
    const blank = kind === "thinking" && open === null && next() < 0.3;
    if (!blank) words += 1;
    const text = blank ? "\n\n" : `w${words} `;
    open = { kind, text: (open?.text ?? "") + text };
    events.push(activity(MEMBER_ID, kind, { turnId: "t1", text }));
  };
  if (late) {
    for (let count = 0; count < 12; count += 1) write();
    events.length = 0;
  }
  const { core, controller } = await started([
    turn("t1", { endedAt: null, state: "running", events: [...rows] }),
  ]);
  core.onOpenPart = () => {
    if (open === null) return;
    events.push(activity(MEMBER_ID, open.kind, { turnId: "t1", text: open.text, whole: true }));
  };
  const shown = () => {
    const state = controller.getState();
    const stored = (state.turns[0]?.events ?? []).map((event) => partOf(event)?.text ?? "");
    return [...stored, ...state.liveTails.map((tail) => tail.text)].join("").match(/w\d+/g) ?? [];
  };
  let seen: string[] = [];
  const check = () => {
    const now = shown();
    // No text that showed goes away.
    expect(now).toEqual(expect.arrayContaining(seen));
    seen = now;
    // With no activity and no read on its way, each word shows one time, in its
    // order. Before that, a row that a read gave before its activities can show
    // two times.
    if (events.length === 0 && core.waiting.length === 0) {
      expect(now).toEqual(Array.from({ length: words }, (_, index) => `w${index + 1}`));
    }
  };
  const deliver = async () => {
    const payload = events.shift();
    if (payload !== undefined) core.emit({ name: "member://activity", payload });
    await flushPromises();
  };
  /** Takes the answer of the waiting read from the store, then gives it. */
  const step = async (give: boolean) => {
    const [call] = core.waiting;
    if (call?.name !== "readTurn") return;
    const after = call.args[2] ?? -1;
    answer ??= turn("t1", {
      endedAt: null,
      state: "running",
      events: rows.filter((event) => event.idx > after),
    });
    if (!give) return;
    core.answer("readTurn", answer);
    answer = null;
    await flushPromises();
  };
  // Late: live text can come before the view asks for the open part.
  if (!late) await step(true);
  for (let count = 0; count < 120; count += 1) {
    const r = next();
    if (r < 0.4) write();
    else if (r < 0.75) await deliver();
    else await step(next() < 0.5);
    if (r >= 0.4) check();
  }
  while (events.length > 0) await deliver();
  while (core.waiting.length > 0) await step(true);
  while (events.length > 0) await deliver();
  while (core.waiting.length > 0) await step(true);
  check();
  expect(core.openPartAsks).toEqual([MEMBER_ID]);
}

describe("the live text and the stored rows", () => {
  test.each([
    ["from the start of the turn", false],
    ["#493: from the middle of the turn", true],
  ])(
    "no order of the activities and the reads loses a text or shows it two times, %s",
    async (_, late) => {
      for (let seed = 1; seed <= 150; seed += 1) {
        await streamRun(seed, late).catch((reason: unknown) => {
          throw new Error(`seed ${seed}: ${String(reason)}`);
        });
      }
    },
  );
});

// #493: the view opens while the agent writes a part.
describe("a view that opens in the middle of a part", () => {
  const running = (events: TranscriptEvent[] = []) =>
    turn("t1", { endedAt: null, state: "running", events });

  test.each(["text", "thinking"] as const)("shows the %s from its start", async (kind) => {
    const { core, controller } = await started([running()]);
    const emit = (text: string, whole = false) =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, kind, { turnId: "t1", text, whole }),
      });
    const texts = () => controller.getState().liveTails.map((tail) => tail.text);
    // A live text comes before the answer of the core: its start is missing.
    emit("three ");
    expect(texts()).toEqual(["three "]);
    // The view asks after its reads, one time.
    expect(core.openPartAsks).toEqual([]);
    core.answer("readTurn", running());
    await flushPromises();
    expect(core.openPartAsks).toEqual([MEMBER_ID]);
    emit("one two three ", true);
    expect(texts()).toEqual(["one two three "]);
    emit("four");
    expect(texts()).toEqual(["one two three four"]);
    expect(core.openPartAsks).toEqual([MEMBER_ID]);
  });

  test("a view with no running turn does not ask", async () => {
    const { core } = await started([turn("t1")]);
    expect(core.openPartAsks).toEqual([]);
  });

  test("a resync asks again, because state events can be lost", async () => {
    const { core } = await started([running()]);
    core.answer("readTurn", running());
    await flushPromises();
    core.emit({ name: "core://resync", payload: { lost: 1 } });
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    core.answer("readTranscript", [running()]);
    await flushPromises();
    core.answer("readTurn", running());
    await flushPromises();
    expect(core.openPartAsks).toEqual([MEMBER_ID, MEMBER_ID]);
  });

  test.each([
    ["after a live text", true],
    ["with no live text", false],
  ])(
    "a long part comes with its end, and the view says that its start is missing, %s",
    async (_, first) => {
      const { core, controller } = await started([running()]);
      core.answer("readTurn", running());
      await flushPromises();
      // A live text came first: the cut part takes its place, and the next
      // text adds to it.
      if (first) {
        core.emit({
          name: "member://activity",
          payload: activity(MEMBER_ID, "text", { turnId: "t1", text: "end " }),
        });
      }
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "text", {
          turnId: "t1",
          text: "end ",
          whole: true,
          skipped: 9,
        }),
      });
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "text", { turnId: "t1", text: "more" }),
      });
      expect(controller.getState().liveTails).toEqual([
        expect.objectContaining({ text: "end more", skipped: 9 }),
      ]);
    },
  );

  test("the cut end of a part whose row came first does not show two times", async () => {
    const { core, controller } = await started([running()]);
    core.answer("readTurn", running());
    await flushPromises();
    core.emit({
      name: "member://changed",
      payload: member(MEMBER_ID, { name: "impl", state: "running" }),
    });
    await flushPromises();
    core.answer("readTurn", running([textRow(0, "start middle end")]));
    await flushPromises();
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "text", {
        turnId: "t1",
        text: "middle ",
        whole: true,
        skipped: 6,
      }),
    });
    expect(controller.getState().liveTails).toEqual([]);
  });

  test("a part whose row came first does not show two times", async () => {
    const { core, controller } = await started([running()]);
    core.answer("readTurn", running());
    await flushPromises();
    // The core sent the part and then wrote its row. A read gives the row first.
    core.emit({
      name: "member://changed",
      payload: member(MEMBER_ID, { name: "impl", state: "running" }),
    });
    await flushPromises();
    core.answer("readTurn", running([textRow(0, "one two")]));
    await flushPromises();
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "text", { turnId: "t1", text: "one ", whole: true }),
    });
    expect(controller.getState().liveTails).toEqual([]);
  });
});

// #515: the activity lane of the core is full. It drops the oldest
// activities, and the last dropped one of the member comes as a mark with
// `lost` and no text (`events.rs`, `Lanes::mark_lost`).
describe("a full activity lane", () => {
  const running = (events: TranscriptEvent[] = []) =>
    turn("t1", { endedAt: null, state: "running", events });
  const DELTAS = Array.from({ length: 8 }, (_, index) => `w${index} `);
  const delta = (text: string) => activity(MEMBER_ID, "text", { turnId: "t1", text });
  /** The lane output when it dropped the deltas `from` to `to` (not included). */
  const laneOutput = (from: number, to: number): ActivityEvent[] =>
    DELTAS.flatMap((text, index) => {
      if (index < from || index >= to) return [delta(text)];
      if (index < to - 1) return [];
      return [activity(MEMBER_ID, "text", { turnId: "t1", text: null, lost: to - from })];
    });

  test("the live text never has a gap with no words, and the part comes whole again", async () => {
    for (let from = 0; from < DELTAS.length; from += 1) {
      for (let to = from + 1; to <= DELTAS.length; to += 1) {
        const { core, controller } = await started([running()]);
        core.answer("readTurn", running());
        await flushPromises();
        const asked = core.openPartAsks.length;
        const where = `deltas ${from} to ${to - 1} lost`;
        const check = (sent: string) => {
          const tails = controller.getState().liveTails;
          const shown = tails.map((tail) => tail.text).join("");
          const gap = tails.some((tail) => tail.gap);
          expect(shown === sent || gap, `${where}: "${shown}" for "${sent}"`).toBe(true);
        };
        for (const event of laneOutput(from, to)) {
          core.emit({ name: "member://activity", payload: event });
          const index = event.text === null ? to - 1 : DELTAS.indexOf(event.text);
          check(DELTAS.slice(0, index + 1).join(""));
        }
        // The view reads the newest page and turn, then asks for the open part.
        core.answer("readTranscript", [running()]);
        await flushPromises();
        core.answer("readTurn", running());
        await flushPromises();
        expect(core.openPartAsks.length, where).toBe(asked + 1);
        core.emit({
          name: "member://activity",
          payload: activity(MEMBER_ID, "text", {
            turnId: "t1",
            text: DELTAS.join(""),
            whole: true,
          }),
        });
        const tails = controller.getState().liveTails;
        expect(
          tails.map((tail) => [tail.text, tail.gap]),
          where,
        ).toEqual([[DELTAS.join(""), false]]);
      }
    }
  });

  test("a lost row signal still reads the turn: the text row comes, and the words go", async () => {
    const { core, controller } = await started([running()]);
    core.answer("readTurn", running());
    await flushPromises();
    core.emit({ name: "member://activity", payload: delta("one ") });
    // "two" and the tool call are lost: the mark has the kind of the tool call.
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "tool_call", { turnId: "t1", tool: "Bash", lost: 2 }),
    });
    expect(controller.getState().liveTails.map((tail) => [tail.text, tail.gap])).toEqual([
      ["one ", true],
    ]);
    const rows = [textRow(0, "one two"), row(1, "tool_call", { id: "c", name: "Bash", input: {} })];
    core.answer("readTranscript", [running(rows)]);
    await flushPromises();
    core.answer("readTurn", running(rows));
    await flushPromises();
    expect(controller.getState().liveTails).toEqual([]);
    expect(core.openPartAsks).toEqual([MEMBER_ID, MEMBER_ID]);
  });
});

describe("the live follow", () => {
  test("a tool call of a known turn reads the rows after its last row", async () => {
    const { core } = await started([
      turn("t1", { endedAt: null, state: "running", events: [textRow(0, "a"), textRow(1, "b")] }),
    ]);
    // The first page ends with a running turn: it reads that turn once.
    core.answer("readTurn", turn("t1", { endedAt: null, state: "running", events: [] }));
    await flushPromises();
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "tool_call", { turnId: "t1" }),
    });
    await flushPromises();
    expect(core.waiting).toEqual([{ name: "readTurn", args: [MEMBER_ID, "t1", 1] }]);
  });

  // #459, issue 5 (b), review P2-1 of PR #475: the activity `plan` comes
  // after the plan row, so the view reads the plan at once.
  test("a plan activity reads the rows after the last row", async () => {
    const { core } = await started([
      turn("t1", { endedAt: null, state: "running", events: [textRow(0, "a")] }),
    ]);
    core.answer("readTurn", turn("t1", { endedAt: null, state: "running", events: [] }));
    await flushPromises();
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "plan", { turnId: "t1" }),
    });
    await flushPromises();
    expect(core.waiting).toEqual([{ name: "readTurn", args: [MEMBER_ID, "t1", 0] }]);
  });

  // #490: the supervisor writes the row of a part before the first activity of
  // the other kind.
  test("a change between text and thinking reads the rows, and more of the same kind does not", async () => {
    const { core, controller } = await started([turn("t1", { endedAt: null, state: "running" })]);
    core.answer("readTurn", turn("t1", { endedAt: null, state: "running", events: [] }));
    await flushPromises();
    const part = async (kind: "text" | "thinking", text: string) => {
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, kind, { turnId: "t1", text }),
      });
      await flushPromises();
    };
    await part("thinking", "I ");
    await part("thinking", "look.");
    expect(core.waiting).toEqual([]);
    await part("text", "I start.");
    expect(core.waiting).toEqual([{ name: "readTurn", args: [MEMBER_ID, "t1", null] }]);
    core.answer(
      "readTurn",
      turn("t1", { endedAt: null, state: "running", events: [thinkingRow(0, "I look.")] }),
    );
    await flushPromises();
    expect(controller.getState().liveTails.map((tail) => tail.text)).toEqual(["I start."]);
    expect(core.waiting).toEqual([]);
  });

  test("one read at a time, and signals during a read give one more read", async () => {
    const { core, controller } = await started([turn("t1", { events: [textRow(0, "a")] })]);
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "turn_completed", { turnId: "t1" }),
    });
    await flushPromises();
    expect(core.waiting.map((call) => call.name)).toEqual(["readTurn"]);
    // Three signals during the read.
    for (const kind of ["tool_call", "tool_result", "error"] as const) {
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, kind, { turnId: "t1" }),
      });
    }
    await flushPromises();
    expect(core.waiting.length).toBe(1);
    core.answer("readTurn", turn("t1", { events: [textRow(1, "b")] }));
    await flushPromises();
    // One more read, after the last row that the first read gave.
    expect(core.waiting).toEqual([{ name: "readTurn", args: [MEMBER_ID, "t1", 1] }]);
    core.answer("readTurn", turn("t1", { events: [] }));
    await flushPromises();
    expect(core.waiting).toEqual([]);
    expect(controller.getState().turns[0]?.events.map((event) => event.idx)).toEqual([0, 1]);
  });

  test("turn_started reads the newest page and adds the new turn at the end", async () => {
    const { core, controller } = await started([turn("t1")]);
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "turn_started", { turnId: "t2" }),
    });
    await flushPromises();
    expect(core.waiting).toEqual([
      { name: "readTranscript", args: [MEMBER_ID, null, FOLLOW_PAGE] },
    ]);
    core.answer("readTranscript", [turn("t1"), turn("t2", { endedAt: null, state: "running" })]);
    await flushPromises();
    expect(ids(controller)).toEqual(["t1", "t2"]);
    // The newest turn runs: its rows are read.
    expect(core.waiting).toEqual([{ name: "readTurn", args: [MEMBER_ID, "t2", null] }]);
  });

  test("a lost turn_started: the next member://changed reads the newest page and adds the turn", async () => {
    const { core, controller } = await started([turn("t1")]);
    // `turn_started` of t2 is lost. A row signal of t2 comes: the view
    // does not have t2, so it reads the newest page.
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "tool_call", { turnId: "t2" }),
    });
    await flushPromises();
    expect(core.waiting).toEqual([
      { name: "readTranscript", args: [MEMBER_ID, null, FOLLOW_PAGE] },
    ]);
    core.answer("readTranscript", [turn("t1")]);
    await flushPromises();
    // Also the state change of the member reads the newest page.
    core.emit({
      name: "member://changed",
      payload: member(MEMBER_ID, { name: "impl", state: "running" }),
    });
    await flushPromises();
    core.answer("readTranscript", [turn("t1"), turn("t2", { events: [textRow(0, "done")] })]);
    await flushPromises();
    expect(ids(controller)).toEqual(["t1", "t2"]);
  });

  // The review of PR #470: the cheapest read at `member://changed`.
  test("member://changed with no change of the state and no running turn reads nothing", async () => {
    const { core, controller } = await started();
    core.emit({
      name: "member://changed",
      payload: member(MEMBER_ID, { name: "impl", pendingDeliveries: 3 }),
    });
    await flushPromises();
    expect(core.waiting).toEqual([]);
    expect(controller.getState().header?.member.pendingDeliveries).toBe(3);
  });

  test("member://changed while the newest turn runs reads only its new rows", async () => {
    const running = turn("t1", { state: "running", endedAt: null, events: [textRow(0, "a")] });
    const { core, controller } = await started([running]);
    core.answer("readTurn", { ...running, events: [] });
    await flushPromises();
    // The pending count changes: a steered row can have come.
    core.emit({
      name: "member://changed",
      payload: member(MEMBER_ID, { name: "impl", state: "running", pendingDeliveries: 1 }),
    });
    await flushPromises();
    expect(core.waiting).toEqual([{ name: "readTurn", args: [MEMBER_ID, "t1", 0] }]);
    core.answer("readTurn", { ...running, events: [row(1, "steered", { text: "urgent" })] });
    await flushPromises();
    expect(core.waiting).toEqual([]);
    expect(controller.getState().turns[0]?.events).toHaveLength(2);
  });

  test("member://changed: a running turn that ended while the member runs on reads the newest page", async () => {
    const running = turn("t1", { state: "running", endedAt: null });
    const { core, controller } = await started([running]);
    core.answer("readTurn", running);
    await flushPromises();
    core.emit({
      name: "member://changed",
      payload: member(MEMBER_ID, { name: "impl", state: "running", pendingDeliveries: 2 }),
    });
    await flushPromises();
    core.answer("readTurn", { ...running, state: "completed", endedAt: 5 });
    await flushPromises();
    expect(core.waiting).toEqual([
      { name: "readTranscript", args: [MEMBER_ID, null, FOLLOW_PAGE] },
    ]);
    core.answer("readTranscript", [
      { ...running, state: "completed", endedAt: 5 },
      turn("t2", { state: "running", endedAt: null }),
    ]);
    await flushPromises();
    expect(ids(controller)).toEqual(["t1", "t2"]);
  });

  test("member://changed: a running turn that ended with the member idle reads nothing more", async () => {
    const running = turn("t1", { state: "running", endedAt: null });
    const { core } = await started([running]);
    core.answer("readTurn", running);
    await flushPromises();
    core.emit({
      name: "member://changed",
      payload: member(MEMBER_ID, { name: "impl", state: "idle" }),
    });
    await flushPromises();
    core.answer("readTurn", { ...running, state: "completed", endedAt: 5 });
    await flushPromises();
    expect(core.waiting).toEqual([]);
  });

  test("a page that does not join the view is read again with 50 turns", async () => {
    const { core, controller } = await started([turn("t1")]);
    core.emit({ name: "core://resync", payload: { lost: 9 } });
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    const newer = ["t3", "t4", "t5", "t6", "t7"].map((id) => turn(id));
    core.answer("readTranscript", newer);
    await flushPromises();
    expect(core.waiting).toEqual([{ name: "readTranscript", args: [MEMBER_ID, null, PAGE_LIMIT] }]);
    core.answer("readTranscript", [turn("t1"), turn("t2"), ...newer]);
    await flushPromises();
    expect(ids(controller)).toEqual(["t1", "t2", "t3", "t4", "t5", "t6", "t7"]);
  });

  test("a full page that still does not join replaces the list", async () => {
    const { core, controller } = await started([turn("t0")]);
    core.emit({
      name: "member://changed",
      payload: member(MEMBER_ID, { name: "impl", state: "running" }),
    });
    await flushPromises();
    const page = (count: number) => Array.from({ length: count }, (_, index) => turn(`n${index}`));
    core.answer("readTranscript", page(FOLLOW_PAGE));
    await flushPromises();
    core.answer("readTranscript", page(PAGE_LIMIT));
    await flushPromises();
    expect(ids(controller)).toEqual(page(PAGE_LIMIT).map((item) => item.id));
    expect(controller.getState().fromStart).toBe(false);
  });

  test("a resync reads the header and the newest page again", async () => {
    const { core } = await started();
    core.emit({ name: "core://resync", payload: { lost: 1 } });
    await flushPromises();
    expect(core.waiting.map((call) => call.name)).toEqual(["getAgent"]);
    core.answer("getAgent", header());
    await flushPromises();
    expect(core.waiting.map((call) => call.name)).toEqual(["readTranscript"]);
  });

  test("an event of another member or room changes nothing and reads nothing", async () => {
    const { core, controller } = await started();
    const before = controller.getState();
    core.emit({
      name: "member://activity",
      payload: activity("m2", "turn_started", { turnId: "x" }),
    });
    core.emit({ name: "member://changed", payload: member("m2") });
    core.emit({ name: "room://deleted", payload: { roomId: "room-2" } });
    await flushPromises();
    expect(core.waiting).toEqual([]);
    expect(controller.getState()).toBe(before);
  });

  test("room://deleted of the room ends each read", async () => {
    const { core } = await started();
    core.emit({ name: "room://deleted", payload: { roomId: ROOM_ID } });
    core.emit({ name: "member://changed", payload: member(MEMBER_ID) });
    core.emit({ name: "core://resync", payload: { lost: 1 } });
    await flushPromises();
    expect(core.waiting).toEqual([]);
  });

  test("a failed read shows the error, and refresh reads again", async () => {
    const { core, controller } = await started();
    core.emit({
      name: "member://changed",
      payload: member(MEMBER_ID, { name: "impl", state: "running" }),
    });
    await flushPromises();
    core.fail("readTranscript", new CoreError("database", "the database failed"));
    await flushPromises();
    expect(controller.getState().readError?.kind).toBe("database");
    controller.refresh();
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    core.answer("readTranscript", [turn("t1")]);
    await flushPromises();
    expect(controller.getState().readError).toBeNull();
  });

  test("an invalid answer of read_turn (the row is not written yet) is no error", async () => {
    const { core, controller } = await started();
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "tool_call", { turnId: "t1" }),
    });
    await flushPromises();
    core.fail("readTurn", new CoreError("invalid", "this turn is not a turn of this agent"));
    await flushPromises();
    expect(controller.getState().readError).toBeNull();
  });
});

describe("the actions", () => {
  test("loadOlder reads the page before the first turn and puts it first", async () => {
    const many = Array.from({ length: PAGE_LIMIT }, (_, index) => turn(`t${index + 10}`));
    const { core, controller } = await started(many);
    expect(controller.getState().fromStart).toBe(false);
    const done = controller.loadOlder();
    await flushPromises();
    expect(core.waiting).toEqual([
      { name: "readTranscript", args: [MEMBER_ID, "t10", PAGE_LIMIT] },
    ]);
    core.answer("readTranscript", [turn("t8"), turn("t9")]);
    await done;
    expect(ids(controller).slice(0, 3)).toEqual(["t8", "t9", "t10"]);
    expect(controller.getState().fromStart).toBe(true);
  });
});

// #459, issue 5 (d): the marks of compaction, restart and moderator control.
describe("the marks", () => {
  // Review P3-4 of PR #475: a page of the view has the size of a page of
  // the core. A shorter page tells the view that it read the first event.
  test("EVENT_PAGE is READ_ROOM_EVENTS_LIMIT of the core and ROOM_EVENTS_LIMIT of the app store", () => {
    const found = /pub const READ_ROOM_EVENTS_LIMIT: u32 = ([0-9_]+);/.exec(moderationRs);
    expect(found?.[1]).toBeDefined();
    expect(EVENT_PAGE).toBe(Number(found?.[1]?.replaceAll("_", "")));
    expect(EVENT_PAGE).toBe(ROOM_EVENTS_LIMIT);
  });

  const compacted = (id: number, at: number, member = MEMBER_ID, after: number | null = null) =>
    roomEvent(id, at, {
      type: "compacted",
      member,
      cause: "requested",
      trigger: "human",
      beforeTokens: 1000,
      afterTokens: after,
    });

  test("after the header and the first page, it reads the newest room events and keeps those of its member", async () => {
    const core = new FakeAgentCore();
    core.events = [
      compacted(1, 5),
      compacted(2, 6, "m2"),
      roomEvent(3, 7, { type: "restart_failed", member: MEMBER_ID }),
      roomEvent(4, 8, { type: "paused", reason: "human" }),
      roomEvent(5, 9, {
        type: "moderator_control",
        member: MEMBER_ID,
        by: "m-mod",
        action: "compact",
        keep: false,
      }),
    ];
    const controller = createHistoryController(MEMBER_ID, core.api);
    controller.start();
    core.listen();
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    expect(core.eventReads).toEqual([]);
    core.answer("readTranscript", [turn("t1", { startedAt: 1 })]);
    await flushPromises();
    expect(core.eventReads).toEqual([[ROOM_ID, null, null, EVENT_PAGE]]);
    expect(controller.getState().marks.map((mark) => mark.id)).toEqual([1, 3, 5]);
  });

  test("room://event adds a mark of the member, and a newer form replaces it", async () => {
    const { core, controller } = await started();
    core.emit({ name: "room://event", payload: compacted(7, 10) });
    core.emit({ name: "room://event", payload: compacted(8, 10, "m2") });
    core.emit({ name: "room://event", payload: { ...compacted(9, 10), roomId: "room-2" } });
    expect(controller.getState().marks.map((mark) => mark.id)).toEqual([7]);
    core.emit({ name: "room://event", payload: compacted(7, 10, MEMBER_ID, 400) });
    const [mark] = controller.getState().marks;
    expect(mark?.kind.type === "compacted" && mark.kind.afterTokens).toBe(400);
    // An older form never takes the size away again.
    core.emit({ name: "room://event", payload: compacted(7, 10) });
    const [same] = controller.getState().marks;
    expect(same?.kind.type === "compacted" && same.kind.afterTokens).toBe(400);
  });

  test("a full page of events reads the pages before it until the first loaded turn", async () => {
    const core = new FakeAgentCore();
    // 450 events: the newest page of 200 starts at time 251, after the turn.
    core.events = Array.from({ length: 450 }, (_, index) => compacted(index + 1, index + 1));
    const controller = createHistoryController(MEMBER_ID, core.api);
    controller.start();
    core.listen();
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    core.answer("readTranscript", [turn("t1", { startedAt: 100 })]);
    await flushPromises();
    expect(core.eventReads).toEqual([
      [ROOM_ID, null, null, EVENT_PAGE],
      [ROOM_ID, null, 251, EVENT_PAGE],
    ]);
    expect(controller.getState().marks).toHaveLength(400);
  });

  test("a resync reads the events after the newest one that it read", async () => {
    const { core, controller } = await started();
    core.events = [compacted(1, 5), compacted(2, 6)];
    core.emit({ name: "core://resync", payload: { lost: 1 } });
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    core.answer("readTranscript", [turn("t1", { events: [textRow(0, "a")] })]);
    await flushPromises();
    // The first read (no event yet), then the read of the resync.
    expect(core.eventReads).toEqual([
      [ROOM_ID, null, null, EVENT_PAGE],
      [ROOM_ID, null, null, EVENT_PAGE],
    ]);
    expect(controller.getState().marks.map((mark) => mark.id)).toEqual([1, 2]);
    core.events.push(compacted(3, 7));
    core.emit({ name: "core://resync", payload: { lost: 1 } });
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    core.answer("readTranscript", [turn("t1", { events: [textRow(0, "a")] })]);
    await flushPromises();
    expect(core.eventReads.at(-1)).toEqual([ROOM_ID, 2, null, EVENT_PAGE]);
    expect(controller.getState().marks.map((mark) => mark.id)).toEqual([1, 2, 3]);
  });

  // Review P2-2 of PR #475: a resync while "Load older turns" runs.
  test("a resync during Load older turns still reads the events after the newest one", async () => {
    const core = new FakeAgentCore();
    core.events = [compacted(1, 5)];
    const many = Array.from({ length: PAGE_LIMIT }, (_, index) => turn(`t${index + 10}`));
    const controller = createHistoryController(MEMBER_ID, core.api);
    controller.start();
    core.listen();
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    core.answer("readTranscript", many);
    await flushPromises();
    expect(controller.getState().marks.map((mark) => mark.id)).toEqual([1]);
    // An event that the view does not get (a lost event), then the
    // older page and the resync at the same time.
    core.events.push(compacted(2, 6));
    const done = controller.loadOlder();
    await flushPromises();
    core.emit({ name: "core://resync", payload: { lost: 1 } });
    await flushPromises();
    core.answer("readTranscript", [turn("t8"), turn("t9")]);
    await done;
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    core.answer("readTranscript", many);
    await flushPromises();
    expect(core.eventReads.at(-1)).toEqual([ROOM_ID, 1, null, EVENT_PAGE]);
    expect(controller.getState().marks.map((mark) => mark.id)).toEqual([1, 2]);
  });

  test("a failed read of the events shows the error", async () => {
    const core = new FakeAgentCore();
    core.eventsFailure = new CoreError("unavailable", "no core");
    const controller = createHistoryController(MEMBER_ID, core.api);
    controller.start();
    core.listen();
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    core.answer("readTranscript", [turn("t1")]);
    await flushPromises();
    expect(controller.getState().readError?.kind).toBe("unavailable");
  });
});
