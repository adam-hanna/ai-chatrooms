// The history of one agent (docs/design-agent-view.md, sections 3.3, 4.2, 4.3
// and 4.4).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { CoreError } from "../../core/errors";
import { activity, member, turn } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { AgentHistory, TEXTS } from "./AgentHistory";
import { LONG_LINES } from "./RowItem";
import { PAGE_LIMIT } from "./state";
import { FakeAgentCore, header, MEMBER_ID, roomEvent, row, textRow } from "./testing";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const IMPL = member(MEMBER_ID, { name: "impl" });

/** Renders the history and answers its first reads. */
async function open(turns: TranscriptTurn[], core = new FakeAgentCore()) {
  const view = render(<AgentHistory member={IMPL} active={true} api={core.api} />);
  await settle(() => core.listen());
  await settle(() => core.answer("getAgent", header()));
  await settle(() => core.answer("readTranscript", turns));
  const newest = turns.at(-1);
  if (newest !== undefined && newest.endedAt === null) {
    await settle(() => core.answer("readTurn", { ...newest, events: [] }));
  }
  const show = (active: boolean) =>
    settle(() => view.rerender(<AgentHistory member={IMPL} active={active} api={core.api} />));
  return { core, show };
}

/** A row that is not a text: after a stored text row, the view drops the late text activities. */
const call = (idx: number) => row(idx, "tool_call", { id: `c${idx}`, name: "Bash", input: {} });

const running = (events: TranscriptEvent[], id = "t1") =>
  turn(id, { state: "running", endedAt: null, input: "", events });

const box = (): HTMLElement => screen.getByRole("region", { name: "History of impl" });

const writes = (core: FakeAgentCore, text: string, turnId = "t1") =>
  settle(() =>
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "text", { turnId, text }),
    }),
  );

/** The supervisor wrote `rows` of the running turn. */
async function addRows(core: FakeAgentCore, rows: TranscriptEvent[]): Promise<void> {
  await settle(() =>
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "tool_call", { turnId: "t1", tool: "Bash" }),
    }),
  );
  await settle(() => core.answer("readTurn", running(rows)));
}

const unitKeys = () =>
  [...box().querySelectorAll<HTMLElement>("[data-unit]")].map((item) => item.dataset.unit);

describe("the full text", () => {
  const MESSAGE = "I found the cause.\n\nThe call is in the `finally` block.\nPlease review it.";

  test("a sent message shows whole, with its line breaks and no click", async () => {
    await open([
      turn("t1", {
        events: [
          row(0, "tool_call", {
            id: "c",
            name: "mcp__room__send",
            input: { to: ["reviewer"], kind: "request", body: MESSAGE },
          }),
          row(1, "tool_result", { id: "c", ok: true, summary: '{"seq":6}' }),
        ],
      }),
    ]);
    const texts = [...box().querySelectorAll("pre")].map((item) => item.textContent);
    expect(texts).toContain(MESSAGE);
    expect(texts).toContain('{"seq":6}');
    expect(box().textContent).toContain('to: ["reviewer"]');
    expect(box().textContent).toContain("mcp__room__send");
    expect(box().textContent).not.toContain("\\n");
    // Nothing is folded, so the row has no button.
    expect(within(box()).queryAllByRole("button")).toEqual([]);
  });

  test("a result of 16 KiB, the turn input, an urgent message, an error and each plan show whole", async () => {
    const result = "0123456789abcde\n".repeat(1024);
    const input = "Read the plan.\n".repeat(3000);
    const plan = (step: string, status: string) => ({
      explanation: `Plan: ${step}`,
      steps: [{ step, status }],
    });
    await open([
      turn("t1", {
        input,
        events: [
          row(0, "plan", plan("Find the cause", "in_progress")),
          row(1, "tool_call", { id: "c", name: "Read", input: { file_path: "/a" } }),
          row(2, "tool_result", { id: "c", ok: true, summary: result }),
          row(3, "plan", plan("Write the fix", "completed")),
          row(4, "steered", { text: "Stop the edit of the docs." }),
          row(5, "error", { message: "The CLI stopped.", kind: "other", recoverable: true }),
          row(6, "text", { parent: "c", text: "The subagent looked." }),
        ],
      }),
    ]);
    const texts = [...box().querySelectorAll("pre")].map((item) => item.textContent);
    expect(texts).toContain(input);
    expect(texts).toContain(result);
    for (const text of [
      "Plan: Find the cause",
      "in progress: Find the cause",
      "completed: Write the fix",
      "Stop the edit of the docs.",
      "The CLI stopped.",
      "The subagent looked.",
    ]) {
      expect(box().textContent).toContain(text);
    }
    expect(box().textContent).not.toContain("…");
  });

  test("a very long block starts open, and Collapse and Expand hide and show it", async () => {
    const long = "line\n".repeat(LONG_LINES + 1);
    await open([
      turn("t1", {
        input: "",
        events: [row(0, "tool_result", { id: "x", ok: false, summary: long })],
      }),
    ]);
    const collapse = screen.getByRole("button", { name: "Collapse the result" });
    expect(collapse.getAttribute("aria-expanded")).toBe("true");
    expect([...box().querySelectorAll("pre")].at(-1)?.textContent).toBe(long);
    fireEvent.click(collapse);
    const expand = screen.getByRole("button", { name: "Expand the result" });
    expect(expand.textContent).toBe(`Expand (${LONG_LINES + 1} lines)`);
    expect(expand.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(expand);
    expect([...box().querySelectorAll("pre")].at(-1)?.textContent).toBe(long);
  });

  test("a part that the store does not have shows in words, with its size", async () => {
    await open([
      turn("t1", {
        events: [
          row(0, "tool_result", {
            id: "x",
            ok: true,
            summary: `${"x".repeat(16_384)}\n[48211 more bytes]`,
          }),
        ],
      }),
    ]);
    expect(screen.getByText(/48,211 bytes are not stored/)).toBeTruthy();
    expect(box().textContent).not.toContain("[48211 more bytes]");
  });

  test("a text is text only: markup shows as it is, and a hidden character is visible", async () => {
    await open([
      turn("t1", {
        events: [
          textRow(0, "See <img src=x onerror=alert(1)> now"),
          row(1, "tool_call", {
            id: "c",
            name: "Ba‮sh",
            input: { command: "echo <b>hi</b>​" },
          }),
        ],
      }),
    ]);
    expect(box().querySelector("img, b")).toBeNull();
    expect(box().textContent).toContain("<img src=x onerror=alert(1)>");
    expect(box().textContent).toContain("echo <b>hi</b>[U+200B]");
    expect(box().textContent).toContain("Ba[U+202E]sh");
  });
});

describe("the live follow", () => {
  test("a running turn shows its live text, then the stored rows", async () => {
    const { core } = await open([running([textRow(0, "I start."), call(1)])]);
    await writes(core, "Now I ");
    await writes(core, "write.");
    const live = box().querySelector(".agent-message-live");
    expect(live?.textContent).toContain("Now I write.");
    expect(live?.getAttribute("aria-live")).toBe("off");
    await addRows(core, [textRow(2, "Now I write."), call(3)]);
    expect(box().querySelector(".agent-message-live")).toBeNull();
    expect(unitKeys()).toEqual(["t1/head", "t1/0", "t1/1", "t1/2", "t1/3"]);
  });

  test("a text activity with 50 turns loaded parses no row again", async () => {
    const turns = Array.from({ length: PAGE_LIMIT - 1 }, (_, index) =>
      turn(`t-${index}`, {
        events: [
          textRow(0, `Part ${index}`),
          row(1, "tool_call", { id: "c", name: "Bash", input: { command: "ls" } }),
          row(2, "tool_result", { id: "c", ok: true, summary: "ok\n".repeat(20) }),
        ],
      }),
    );
    const { core } = await open([...turns, running([call(0)])]);
    const parse = vi.spyOn(JSON, "parse");
    for (const part of ["Now ", "I ", "write."]) await writes(core, part);
    expect(box().querySelector(".agent-message-live")?.textContent).toContain("Now I write.");
    expect(parse).not.toHaveBeenCalled();
  });

  test("the status line says a new turn and the end of a turn, not each row or text", async () => {
    const { core } = await open([running([textRow(0, "I start.")])]);
    const said = () => screen.getByRole("status").textContent;
    await writes(core, "Now I write.");
    await addRows(core, [row(1, "tool_call", { id: "c", name: "Bash", input: {} })]);
    expect(said()).toBe("");
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "turn_completed", { turnId: "t1" }),
      }),
    );
    await settle(() => core.answer("readTurn", { ...running([]), state: "completed", endedAt: 9 }));
    expect(said()).toBe(TEXTS.turnEnded);
  });
});

describe("the texts of the history", () => {
  test("an agent with no turn", async () => {
    await open([]);
    expect(screen.getByText(TEXTS.noTurns)).toBeTruthy();
    expect(screen.queryByRole("button", { name: TEXTS.loadOlder })).toBeNull();
  });

  test("a failed read shows the error with Read again", async () => {
    const core = new FakeAgentCore();
    render(<AgentHistory member={IMPL} active={true} api={core.api} />);
    await settle(() => core.listen());
    await settle(() => core.answer("getAgent", header()));
    await settle(() => core.fail("readTranscript", new CoreError("database", "no database")));
    expect(screen.getByRole("alert").textContent).toContain("no database");
    fireEvent.click(screen.getByRole("button", { name: "Read again" }));
    await settle(() => core.answer("readTranscript", [turn("t1")]));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("article", { name: /Delivery/ })).toBeTruthy();
  });

  test("a compaction and a control of the moderator show as marks between the turns", async () => {
    const core = new FakeAgentCore();
    core.events = [
      roomEvent(1, 150, {
        type: "compacted",
        member: MEMBER_ID,
        cause: "requested",
        trigger: "moderator",
        beforeTokens: 90_000,
        afterTokens: 12_000,
      }),
    ];
    await open(
      [
        turn("t1", { startedAt: 100, endedAt: 140 }),
        turn("t2", { startedAt: 200, endedAt: 240, sessionStart: true }),
      ],
      core,
    );
    const [first, second] = [...box().querySelectorAll(".agent-turns > li")];
    expect(first?.querySelector("[data-mark=compacted]")).not.toBeNull();
    expect(second?.querySelector("[data-mark]")).toBeNull();
    expect(second?.textContent).toContain(TEXTS.newSession);
  });
});

/**
 * A layout for jsdom: a unit is as high as `heightOf` says, below a top part
 * of 40 px, and the box is 500 px high.
 */
function layout(heightOf: (key: string) => number = () => 100): HTMLElement {
  const element = box();
  let top = 0;
  const units = () => [...element.querySelectorAll<HTMLElement>("[data-unit]")];
  const height = () => units().reduce((sum, item) => sum + heightOf(item.dataset.unit ?? ""), 40);
  Object.defineProperties(element, {
    scrollHeight: { configurable: true, get: height },
    clientHeight: { configurable: true, get: () => 500 },
    scrollTop: {
      configurable: true,
      get: () => top,
      set: (value: number) => {
        top = Math.min(Math.max(0, value), Math.max(0, height() - 500));
      },
    },
  });
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    let y = 0;
    let size = 500;
    if (this instanceof HTMLElement && this.dataset.unit !== undefined) {
      y = 40 - top;
      for (const item of units()) {
        size = heightOf(item.dataset.unit ?? "");
        if (item === this) break;
        y += size;
      }
    }
    return { top: y, bottom: y + size, height: size } as DOMRect;
  });
  return element;
}

const scrollTo = (top: number) =>
  settle(() => {
    box().scrollTop = top;
    fireEvent.scroll(box());
  });

const topOf = (key: string): number => {
  const element = box().querySelector(`[data-unit="${key}"]`);
  if (element === null) throw new Error(`no unit ${key}`);
  return element.getBoundingClientRect().top;
};

const jump = () => screen.queryByRole("button", { name: new RegExp(TEXTS.jump) });

describe("the place of the reader", () => {
  const rows = (from: number, to: number) =>
    Array.from({ length: to - from }, (_, index) =>
      row(from + index, "steered", { text: `row ${from + index}` }),
    );

  test("at the newest row, new rows keep the end in view", async () => {
    const { core } = await open([running(rows(0, 20))]);
    layout();
    await addRows(core, rows(20, 25));
    // 40 px, the head and 25 rows of 100 px, less the 500 px of the box.
    expect(box().scrollTop).toBe(40 + 26 * 100 - 500);
    expect(jump()).toBeNull();
  });

  test("a small move up stops the follow, and Jump to newest shows the count and goes to the end", async () => {
    const { core } = await open([running(rows(0, 20))]);
    layout();
    await writes(core, "Now ");
    const end = box().scrollTop;
    // Less than the slack at the bottom: the next live text must not pull back.
    await scrollTo(end - 10);
    await writes(core, "I write.");
    expect(box().scrollTop).toBe(end - 10);
    await addRows(core, rows(20, 23));
    expect(box().scrollTop).toBe(end - 10);
    expect(jump()?.textContent).toBe(`${TEXTS.jump} (3 new rows)`);
    const button = jump();
    if (button === null) throw new Error("no button");
    await settle(() => fireEvent.click(button));
    expect(box().scrollTop).toBe(end + 300);
    expect(jump()).toBeNull();
    expect(document.activeElement).toBe(box());
  });

  test("a row above the view that changes its height does not move the view", async () => {
    let grown = 100;
    const { core } = await open([running(rows(0, 20))]);
    layout((key) => (key === "t1/2" ? grown : 100));
    await writes(core, "Now ");
    await scrollTo(1000);
    const before = topOf("t1/10");
    grown = 700;
    await writes(core, "I write.");
    expect(topOf("t1/10")).toBe(before);
  });

  test("near the top, the older turns come with no click and the view stays", async () => {
    const page = (from: number) =>
      Array.from({ length: PAGE_LIMIT }, (_, index) => turn(`t${from + index}`));
    const { core } = await open(page(1000));
    layout();
    await scrollTo(3000);
    expect(core.waiting).toEqual([]);
    await scrollTo(500);
    expect(core.waiting).toEqual([
      { name: "readTranscript", args: [MEMBER_ID, "t1000", PAGE_LIMIT] },
    ]);
    expect(screen.getByRole("button", { name: "Loading…" })).toBeTruthy();
    const before = topOf("t1005/head");
    await settle(() => core.answer("readTranscript", page(950).slice(10)));
    expect(topOf("t1005/head")).toBe(before);
    expect(unitKeys()[0]).toBe("t960/head");
    // The page was not full: it has the first turn.
    expect(screen.getByText(TEXTS.firstTurn)).toBeTruthy();
    expect(screen.queryByRole("button", { name: TEXTS.loadOlder })).toBeNull();
  });

  test("a failed load of older turns shows the error, and waits for the button", async () => {
    const page = Array.from({ length: PAGE_LIMIT }, (_, index) => turn(`t${index + 100}`));
    const { core } = await open(page);
    layout();
    await scrollTo(100);
    await settle(() => core.fail("readTranscript", new CoreError("database", "no database")));
    expect(screen.getByRole("alert").textContent).toContain("no database");
    await scrollTo(50);
    expect(core.waiting).toEqual([]);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: TEXTS.loadOlder })));
    expect(core.waiting).toHaveLength(1);
    await settle(() => core.answer("readTranscript", [turn("t99")]));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("a very long turn shows whole rows from the end, and the rows before them near the top", async () => {
    const big = Array.from({ length: 60 }, (_, index) =>
      row(index, "tool_result", { id: `x${index}`, ok: true, summary: "x".repeat(16_000) }),
    );
    const { core } = await open([running(big)]);
    const first = unitKeys()[0];
    expect(first).not.toBe("t1/head");
    expect(screen.getByText(TEXTS.partOfTurn)).toBeTruthy();
    layout(() => 1000);
    await writes(core, "Now ");
    // The bottom is far from the top: nothing more comes.
    expect(unitKeys()[0]).toBe(first);
    await scrollTo(300);
    const before = topOf(first ?? "");
    expect(unitKeys().length).toBeGreaterThan(16);
    expect(before).toBe(40 - 300);
    for (let step = 0; step < 10 && unitKeys()[0] !== "t1/head"; step += 1) await scrollTo(0);
    expect(unitKeys()).toHaveLength(61);
    expect(screen.queryByText(TEXTS.partOfTurn)).toBeNull();
    // Each text in the page is whole.
    for (const text of box().querySelectorAll("pre.agent-box")) {
      expect(text.textContent).toHaveLength(16_000);
    }
  });

  test("a collapse of a block that starts above the view brings its row to the top", async () => {
    const long = "line\n".repeat(LONG_LINES + 1);
    // jsdom has no ResizeObserver: the test calls the callback itself.
    let resized: () => void = () => undefined;
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(callback: () => void) {
          resized = callback;
        }
        observe(): void {}
        disconnect(): void {}
      },
    );
    const { core } = await open([
      running([...rows(0, 10), row(10, "error", { message: long }), ...rows(11, 30)]),
    ]);
    layout((key) =>
      key === "t1/10" && screen.queryByRole("button", { name: "Collapse the error" }) !== null
        ? 5000
        : 100,
    );
    await writes(core, "Now ");
    await scrollTo(4000);
    expect(topOf("t1/10")).toBeLessThan(0);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Collapse the error" })));
    await settle(() => resized());
    expect(topOf("t1/10")).toBe(0);
  });
});

describe("a view that does not show", () => {
  test("the reads go on, and the page changes when the view shows again", async () => {
    const { core, show } = await open([running([textRow(0, "I start.")])]);
    await show(false);
    await addRows(core, [row(1, "error", { message: "late" })]);
    expect(unitKeys()).toEqual(["t1/head", "t1/0"]);
    await show(true);
    expect(unitKeys()).toEqual(["t1/head", "t1/0", "t1/1"]);
  });
});
