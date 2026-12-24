// The controller of the agent window (#459, docs/design-agent-view.md,
// sections 3.3 and 4.2): listen first, then read; one read at a time; the
// live follow that does not miss a turn.

import { describe, expect, test } from "vitest";
import { CoreError } from "../../core/errors";
import { ROOM_EVENTS_LIMIT } from "../../state/controller";
import { activity, flushPromises, member, ROOM_ID, summary, turn } from "../../state/testing";
import { type AgentWindowController, createAgentWindowController, EVENT_PAGE } from "./controller";
import { FOLLOW_PAGE, PAGE_LIMIT } from "./state";
import { FakeAgentCore, header, MEMBER_ID, roomEvent, row, textRow } from "./testing";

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
): Promise<{ core: FakeAgentCore; controller: AgentWindowController; stop: () => void }> {
  const core = new FakeAgentCore();
  const controller = createAgentWindowController(MEMBER_ID, core.api);
  const stop = controller.start();
  core.listen();
  await flushPromises();
  core.answer("getAgent", header());
  await flushPromises();
  core.answer("readTranscript", first);
  await flushPromises();
  return { core, controller, stop };
}

function ids(controller: AgentWindowController): string[] {
  return controller.getState().turns.map((item) => item.id);
}

describe("the start", () => {
  test("listens first, then reads the header, then the newest page of 50 turns", async () => {
    const core = new FakeAgentCore();
    const controller = createAgentWindowController(MEMBER_ID, core.api);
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
    const controller = createAgentWindowController(MEMBER_ID, core.api);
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
    const controller = createAgentWindowController(MEMBER_ID, core.api);
    const stop = controller.start();
    stop();
    core.listen();
    await flushPromises();
    expect(core.log).toEqual(["listen", "unlisten"]);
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
  // after the plan row, so the window reads the plan at once.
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
    // `turn_started` of t2 is lost. A row signal of t2 comes: the window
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

  test("a page that does not join the window is read again with 50 turns", async () => {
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
    core.emit({ name: "room://changed", payload: summary({ id: "room-2", state: "paused" }) });
    core.emit({ name: "room://deleted", payload: { roomId: "room-2" } });
    await flushPromises();
    expect(core.waiting).toEqual([]);
    expect(controller.getState()).toBe(before);
  });

  test("room://changed updates the room state of the header", async () => {
    const { core, controller } = await started();
    core.emit({ name: "room://changed", payload: summary({ id: ROOM_ID, state: "paused" }) });
    expect(controller.getState().header?.roomState).toBe("paused");
  });

  test("room://deleted of the room ends each read", async () => {
    const { core, controller } = await started();
    core.emit({ name: "room://deleted", payload: { roomId: ROOM_ID } });
    expect(controller.getState().gone).toBe("roomDeleted");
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

  test("stopTurn calls stop_turn for the member and rejects with a CoreError", async () => {
    const { core, controller } = await started();
    const done = controller.stopTurn();
    await flushPromises();
    core.fail("stopTurn", { kind: "invalid", message: "no turn runs" });
    await expect(done).rejects.toBeInstanceOf(CoreError);
    expect(core.calls.at(-1)).toEqual({ name: "stopTurn", args: [MEMBER_ID] });
  });
});

// #459, issue 5 (d): the marks of compaction, restart and moderator control.
describe("the marks", () => {
  // Review P3-4 of PR #475: a page of the window has the size of a page of
  // the core. A shorter page tells the window that it read the first event.
  test("EVENT_PAGE is READ_ROOM_EVENTS_LIMIT of the core and ROOM_EVENTS_LIMIT of the main window", () => {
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
    const controller = createAgentWindowController(MEMBER_ID, core.api);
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
    const controller = createAgentWindowController(MEMBER_ID, core.api);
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
    const controller = createAgentWindowController(MEMBER_ID, core.api);
    controller.start();
    core.listen();
    await flushPromises();
    core.answer("getAgent", header());
    await flushPromises();
    core.answer("readTranscript", many);
    await flushPromises();
    expect(controller.getState().marks.map((mark) => mark.id)).toEqual([1]);
    // An event that the window does not get (a lost event), then the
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
    const controller = createAgentWindowController(MEMBER_ID, core.api);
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
