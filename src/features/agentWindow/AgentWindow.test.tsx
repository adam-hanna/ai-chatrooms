// The view of the agent window (#459, docs/design-agent-view.md, sections
// 3.4, 4.2 and 4.3).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { activity, member, ROOM_ID, summary, turn } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { AgentWindow, newRowsText, TEXTS } from "./AgentWindow";
import { PAGE_LIMIT } from "./state";
import { FakeAgentCore, header, MEMBER_ID, roomEvent, row, textRow } from "./testing";
import { UNKNOWN_WINDOW_TEXT, WindowRoot } from "./WindowRoot";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

/** Renders the window and answers its first reads. */
async function open(turns: TranscriptTurn[], change: Parameters<typeof header>[0] = {}) {
  const core = new FakeAgentCore();
  render(<AgentWindow memberId={MEMBER_ID} api={core.api} />);
  await settle(() => core.listen());
  await settle(() => core.answer("getAgent", header(change)));
  await settle(() => core.answer("readTranscript", turns));
  return core;
}

function body(): HTMLElement {
  return screen.getByRole("main");
}

/** Gives the scroll box of the window a size, as a browser does. */
function sizeBox(height: number, client: number): HTMLElement {
  const box = body();
  Object.defineProperty(box, "scrollHeight", { configurable: true, get: () => height });
  Object.defineProperty(box, "clientHeight", { configurable: true, get: () => client });
  return box;
}

describe("the root by label", () => {
  test("an agent label renders the window of its member", async () => {
    const core = new FakeAgentCore();
    render(<WindowRoot label={`agent-${MEMBER_ID}`} agentApi={core.api} />);
    await settle(() => core.listen());
    expect(core.calls[0]).toEqual({ name: "getAgent", args: [MEMBER_ID] });
  });

  test("an unknown label renders an error text and calls nothing", () => {
    render(<WindowRoot label="agent-a:b" />);
    expect(screen.getByRole("alert").textContent).toBe(UNKNOWN_WINDOW_TEXT);
  });
});

describe("the history", () => {
  test("shows each turn from the first one, with a line before each new session", async () => {
    await open([
      turn("t1", { sessionStart: true, events: [textRow(0, "first answer")] }),
      turn("t2", { events: [textRow(0, "second answer")] }),
      turn("t3", { sessionStart: true, trigger: "handoff", events: [textRow(0, "third")] }),
    ]);
    expect(screen.getByText(TEXTS.firstTurn)).toBeTruthy();
    expect(screen.getAllByText(TEXTS.newSession)).toHaveLength(2);
    expect(
      screen.getAllByRole("article").map((box) => box.getAttribute("aria-labelledby") !== null),
    ).toHaveLength(3);
    expect(body().textContent).toContain("first answer");
    expect(body().textContent).toContain("third");
    expect(screen.getByRole("heading", { level: 1 }).textContent).toContain("impl");
  });

  test("a tool call is one line with its summary, and its result shows 5 lines and +N lines", async () => {
    const lines = Array.from({ length: 8 }, (_, index) => `line ${index + 1}`).join("\n");
    await open([
      turn("t1", {
        events: [
          row(0, "tool_call", {
            id: "c1",
            name: "Bash",
            input: { description: "x", command: "cargo test\n--all" },
          }),
          row(1, "tool_result", { id: "c1", ok: false, summary: lines }),
        ],
      }),
    ]);
    expect(body().textContent).toContain("Bash(cargo test…)");
    const result = body().querySelector(".transcript-term-result");
    expect(result?.classList.contains("transcript-term-failed")).toBe(true);
    expect(result?.textContent).toContain("line 5");
    expect(result?.textContent).not.toContain("line 6");
    fireEvent.click(screen.getByRole("button", { name: "+3 lines" }));
    expect(result?.textContent).toContain("line 8");
  });

  test("Load older turns reads the page before the first turn", async () => {
    const many = Array.from({ length: 50 }, (_, index) =>
      turn(`t${index + 10}`, { startedAt: index + 10 }),
    );
    const core = await open(many);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: TEXTS.loadOlder })));
    expect(core.waiting).toEqual([{ name: "readTranscript", args: [MEMBER_ID, "t10", 50] }]);
    await settle(() => core.answer("readTranscript", [turn("t9")]));
    expect(screen.getByText(TEXTS.firstTurn)).toBeTruthy();
  });
});

describe("the live follow", () => {
  test("a running turn shows its tool calls and results and its live text", async () => {
    const running = turn("t1", {
      state: "running",
      endedAt: null,
      events: [row(0, "tool_result", { id: "c0", ok: true, summary: "Looking." })],
    });
    const core = await open([running]);
    await settle(() => core.answer("readTurn", { ...running, events: [] }));
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "text", { turnId: "t1", text: "Now I run" }),
      }),
    );
    expect(body().querySelector(".agent-window-live")?.textContent).toBe("Now I run");
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "tool_call", { turnId: "t1", tool: "Bash" }),
      }),
    );
    expect(core.waiting).toEqual([{ name: "readTurn", args: [MEMBER_ID, "t1", 0] }]);
    await settle(() =>
      core.answer("readTurn", {
        ...running,
        events: [
          textRow(1, "Now I run"),
          row(2, "tool_call", { id: "c1", name: "Bash", input: { command: "ls" } }),
        ],
      }),
    );
    expect(body().querySelector(".agent-window-live")).toBeNull();
    expect(body().textContent).toContain("Bash(ls)");
  });

  test("keeps its place when the user scrolls up, and Jump to newest shows the count", async () => {
    const core = await open([turn("t1", { events: [textRow(0, "a")] })]);
    const box = sizeBox(1000, 200);
    box.scrollTop = 100;
    await settle(() => fireEvent.scroll(box));
    const jump = screen.getByRole("button", { name: TEXTS.jump });
    expect(jump).toBeTruthy();
    // New rows come: the view stays where it is.
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "turn_started", { turnId: "t2" }),
      }),
    );
    await settle(() =>
      core.answer("readTranscript", [
        turn("t1", { events: [textRow(0, "a")] }),
        turn("t2", { events: [textRow(0, "b"), textRow(1, "c")] }),
      ]),
    );
    expect(box.scrollTop).toBe(100);
    expect(screen.getByRole("button", { name: `${TEXTS.jump} (2 new rows)` })).toBeTruthy();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: /Jump to newest/ })));
    expect(box.scrollTop).toBe(1000);
    expect(screen.queryByRole("button", { name: /Jump to newest/ })).toBeNull();
  });

  test("at the bottom, new rows keep the newest row in view", async () => {
    const core = await open([turn("t1")]);
    const box = sizeBox(1500, 200);
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "turn_started", { turnId: "t2" }),
      }),
    );
    await settle(() =>
      core.answer("readTranscript", [turn("t1"), turn("t2", { events: [textRow(0, "b")] })]),
    );
    expect(box.scrollTop).toBe(1500);
  });
});

describe("the header", () => {
  test("Stop turn shows while the agent runs and calls stop_turn", async () => {
    const core = await open([turn("t1")], {
      member: member(MEMBER_ID, { name: "impl", state: "running" }),
    });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Stop turn" })));
    expect(core.calls.at(-1)).toEqual({ name: "stopTurn", args: [MEMBER_ID] });
  });

  test("no Stop turn for an idle agent", async () => {
    await open([turn("t1")]);
    expect(screen.queryByRole("button", { name: "Stop turn" })).toBeNull();
  });

  test("room://changed shows the new room state", async () => {
    const core = await open([turn("t1")]);
    await settle(() =>
      core.emit({ name: "room://changed", payload: summary({ id: ROOM_ID, state: "paused" }) }),
    );
    expect(within(screen.getByRole("banner")).getByText(/\(paused\)/)).toBeTruthy();
  });

  test("a removed agent and a deleted room say so", async () => {
    const core = await open([turn("t1")], {
      member: member(MEMBER_ID, { name: "impl", removed: true }),
    });
    expect(screen.getByText(TEXTS.removed)).toBeTruthy();
    await settle(() => core.emit({ name: "room://deleted", payload: { roomId: ROOM_ID } }));
    expect(screen.getByText(TEXTS.roomDeleted)).toBeTruthy();
    expect(screen.queryByText(TEXTS.removed)).toBeNull();
  });
});

/** The rows of a realistic turn: text, tool calls with inputs, results. */
function busyRows(turnIndex: number, count: number) {
  return Array.from({ length: count }, (_, idx) =>
    idx % 3 === 0
      ? textRow(idx, `Turn ${turnIndex}, part ${idx}: I read the code.`)
      : idx % 3 === 1
        ? row(idx, "tool_call", {
            id: `c${idx}`,
            name: "Bash",
            input: { command: `cargo test part_${idx}`, description: "x".repeat(200) },
          })
        : row(idx, "tool_result", { id: `c${idx - 1}`, ok: true, summary: "ok\n".repeat(20) }),
  );
}

// Review P2-1 of PR #470.
describe("the cost of a render", () => {
  test("a text activity with 50 turns loaded parses no row again", async () => {
    const turns = Array.from({ length: PAGE_LIMIT }, (_, index) =>
      turn(`t${index}`, { events: busyRows(index, 12) }),
    );
    const running = turn("t-run", {
      state: "running",
      endedAt: null,
      events: [row(0, "tool_result", { id: "c0", ok: true, summary: "" })],
    });
    const core = await open([...turns.slice(1), running]);
    await settle(() => core.answer("readTurn", { ...running, events: [] }));
    const parse = vi.spyOn(JSON, "parse");
    for (const part of ["Now ", "I ", "write."]) {
      await settle(() =>
        core.emit({
          name: "member://activity",
          payload: activity(MEMBER_ID, "text", { turnId: "t-run", text: part }),
        }),
      );
    }
    expect(body().querySelector(".agent-window-live")?.textContent).toBe("Now I write.");
    expect(parse).not.toHaveBeenCalled();
  });
});

/**
 * A layout for jsdom: each turn is 100 px high, below a top part of 40 px,
 * and the box scrolls by its `scrollTop`.
 */
function mockLayout(): HTMLElement {
  const box = body();
  const height = () => 40 + box.querySelectorAll("[data-turn]").length * 100;
  Object.defineProperty(box, "scrollHeight", { configurable: true, get: height });
  Object.defineProperty(box, "clientHeight", { configurable: true, get: () => 500 });
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    let top = 0;
    if (this instanceof HTMLElement && this.dataset.turn !== undefined) {
      const index = Array.prototype.indexOf.call(this.parentElement?.children ?? [], this);
      top = 40 + index * 100 - box.scrollTop;
    }
    return {
      top,
      bottom: top + 100,
      left: 0,
      right: 0,
      width: 0,
      height: 100,
      x: 0,
      y: top,
    } as DOMRect;
  });
  return box;
}

function topOf(turnId: string): number {
  const element = body().querySelector(`[data-turn="${turnId}"]`);
  if (element === null) throw new Error(`no turn ${turnId}`);
  return element.getBoundingClientRect().top;
}

// Review P2-3 of PR #470.
describe("the place of the reader", () => {
  test("each Load older turns keeps the old first turn in its place, also past 150 turns", async () => {
    const page = (from: number) =>
      Array.from({ length: PAGE_LIMIT }, (_, index) => turn(`t${from + index}`));
    const core = await open(page(1000));
    const box = mockLayout();
    // The user scrolls to the top: the view stops following.
    box.scrollTop = 0;
    await settle(() => fireEvent.scroll(box));
    for (const from of [950, 900, 850, 800]) {
      const first = `t${from + PAGE_LIMIT}`;
      const before = topOf(first);
      await settle(() => fireEvent.click(screen.getByRole("button", { name: TEXTS.loadOlder })));
      await settle(() => core.answer("readTranscript", page(from)));
      expect(topOf(first), `after the load of ${from}`).toBe(before);
    }
  });

  test("while the view does not follow, the first shown row of a running turn stays", async () => {
    const rows = Array.from({ length: 100 }, (_, idx) => textRow(idx, `row ${idx}`));
    const running = turn("t1", { state: "running", endedAt: null, events: rows });
    const core = await open([running]);
    await settle(() => core.answer("readTurn", { ...running, events: [] }));
    const box = sizeBox(5000, 500);
    box.scrollTop = 100;
    await settle(() => fireEvent.scroll(box));
    const firstRow = () => body().querySelector(".agent-turn-rows > li")?.textContent;
    expect(firstRow()).toBe("row 0");
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "tool_call", { turnId: "t1", tool: "Bash" }),
      }),
    );
    await settle(() =>
      core.answer("readTurn", {
        ...running,
        events: [100, 101, 102].map((idx) => textRow(idx, `row ${idx}`)),
      }),
    );
    expect(firstRow()).toBe("row 0");
    expect(screen.queryByRole("button", { name: /Show earlier rows/ })).toBeNull();
    // Following again shows the newest rows.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: /Jump to newest/ })));
    expect(firstRow()).toBe("row 3");
  });
});

// Review P3-6 of PR #470.
describe("access", () => {
  test("the history takes the keyboard from the first focus, and each turn is an article", async () => {
    await open([turn("t1"), turn("t2")]);
    expect(body().tabIndex).toBe(0);
    expect(screen.queryAllByRole("region")).toHaveLength(0);
    expect(screen.getAllByRole("article")).toHaveLength(2);
  });

  test("the status line says new rows and the end of a turn, not each part of the text", async () => {
    const running = turn("t1", {
      state: "running",
      endedAt: null,
      events: [row(0, "tool_result", { id: "c0", ok: true, summary: "" })],
    });
    const core = await open([running]);
    await settle(() => core.answer("readTurn", { ...running, events: [] }));
    const status = () =>
      screen.getAllByRole("status").find((item) => item.classList.contains("agent-window-status"));
    expect(status()?.textContent).toBe("");
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "tool_call", { turnId: "t1", tool: "Bash" }),
      }),
    );
    await settle(() =>
      core.answer("readTurn", {
        ...running,
        events: [row(1, "tool_call", { id: "c1", name: "Bash", input: { command: "ls" } })],
      }),
    );
    expect(status()?.textContent).toBe(newRowsText(1));
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "text", { turnId: "t1", text: "streaming" }),
      }),
    );
    expect(status()?.textContent).toBe(newRowsText(1));
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "turn_completed", { turnId: "t1" }),
      }),
    );
    await settle(() =>
      core.answer("readTurn", { ...running, state: "completed", endedAt: 9, events: [] }),
    );
    expect(status()?.textContent).toBe(TEXTS.turnEnded);
  });
});

// #459, issue 5: the gaps of the history (docs/design-agent-view.md, section 12).
describe("the history gaps", () => {
  test("a plan: the newest one is a list with a mark for each status, an earlier one is folded", async () => {
    await open([
      turn("t1", {
        events: [
          row(0, "plan", { explanation: null, steps: [{ step: "old step", status: "pending" }] }),
          row(1, "plan", {
            explanation: "the order",
            steps: [
              { step: "read the code", status: "completed" },
              { step: "write the fix", status: "in_progress" },
              { step: "run the tests", status: "pending" },
            ],
          }),
        ],
      }),
    ]);
    const plans = body().querySelectorAll(".transcript-plan");
    expect(plans).toHaveLength(2);
    const [older, newest] = [...plans];
    expect(older?.textContent).not.toContain("old step");
    expect(newest?.textContent).toContain("the order");
    const steps = [...(newest?.querySelectorAll("li") ?? [])].map((item) => item.textContent);
    expect(steps).toEqual([
      "✓ completed: read the code",
      "◐ in progress: write the fix",
      "○ pending: run the tests",
    ]);
    fireEvent.click(within(older as HTMLElement).getByRole("button", { name: /Show plan/ }));
    expect(older?.textContent).toContain("old step");
  });

  test("the text of a subagent is folded under its tool call", async () => {
    await open([
      turn("t1", {
        events: [
          row(0, "tool_call", { id: "toolu_task", name: "Task", input: { prompt: "look" } }),
          row(1, "text", { text: "the subagent found it", parent: "toolu_task" }),
          row(2, "tool_result", { id: "toolu_task", ok: true, summary: "done" }),
          textRow(3, "The agent again."),
        ],
      }),
    ]);
    const call = body().querySelector(".transcript-term-tool");
    expect(call?.textContent).toContain("Task(look)");
    expect(call?.textContent).not.toContain("the subagent found it");
    fireEvent.click(
      within(call as HTMLElement).getByRole("button", { name: /Show subagent text/ }),
    );
    expect(call?.textContent).toContain("the subagent found it");
    expect(body().querySelectorAll(".transcript-term-text")).toHaveLength(1);
  });

  test("a tool result of 16 KiB shows whole when it is unfolded", async () => {
    const text = `${"r".repeat(16 * 1024 - 3)}end`;
    await open([
      turn("t1", {
        events: [
          row(0, "tool_call", { id: "c1", name: "Bash", input: { command: "cat big" } }),
          row(1, "tool_result", { id: "c1", ok: true, summary: text }),
        ],
      }),
    ]);
    const result = body().querySelector(".transcript-term-result");
    expect(result?.textContent).not.toContain("end");
    fireEvent.click(within(result as HTMLElement).getByRole("button", { name: /^\+/ }));
    expect(result?.textContent).toContain(text);
    expect(result?.textContent).not.toContain("are not shown");
  });

  test("a compaction, a failed restart and a control of the moderator show as marks between the turns", async () => {
    const core = new FakeAgentCore();
    core.events = [
      roomEvent(1, 15, {
        type: "moderator_control",
        member: MEMBER_ID,
        by: "m-mod",
        action: "compact",
        keep: true,
      }),
      roomEvent(2, 16, {
        type: "compacted",
        member: MEMBER_ID,
        cause: "requested",
        trigger: "moderator",
        beforeTokens: 182_000,
        afterTokens: 41_000,
      }),
      roomEvent(3, 25, { type: "restart_failed", member: MEMBER_ID }),
      roomEvent(4, 26, {
        type: "compacted",
        member: "m2",
        cause: "provider",
        trigger: null,
        beforeTokens: null,
        afterTokens: null,
      }),
    ];
    render(<AgentWindow memberId={MEMBER_ID} api={core.api} />);
    await settle(() => core.listen());
    await settle(() => core.answer("getAgent", header()));
    await settle(() =>
      core.answer("readTranscript", [
        turn("t1", { startedAt: 10, events: [textRow(0, "one")] }),
        turn("t2", { startedAt: 20, events: [textRow(0, "two")] }),
      ]),
    );
    const turnsList = screen.getAllByRole("article");
    expect(turnsList).toHaveLength(2);
    const marks = [...body().querySelectorAll<HTMLElement>(".agent-window-mark")];
    expect(marks.map((mark) => mark.dataset.mark)).toEqual([
      "moderator_control",
      "compacted",
      "restart_failed",
    ]);
    expect(marks[0]?.textContent).toContain(
      "The moderator asked to compact impl, with text to keep.",
    );
    expect(marks[1]?.textContent).toContain("impl was compacted: 182k → 41k tokens");
    expect(marks[2]?.classList.contains("agent-window-mark-failed")).toBe(true);
    // The first two marks come after turn 1, the third after turn 2.
    const items = body().querySelectorAll(".agent-window-turns > li");
    expect(items[0]?.querySelectorAll(".agent-window-mark")).toHaveLength(2);
    expect(items[1]?.querySelectorAll(".agent-window-mark")).toHaveLength(1);
    // A new event of the member comes with room://event.
    await settle(() =>
      core.emit({
        name: "room://event",
        payload: roomEvent(5, 30, {
          type: "restarted",
          member: MEMBER_ID,
          reason: "handoff",
          trigger: "human",
        }),
      }),
    );
    expect(items[1]?.querySelectorAll(".agent-window-mark")).toHaveLength(2);
  });
});
