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
import { LIVE_LIMIT, PAGE_LIMIT } from "./state";
import {
  cutResult,
  FakeAgentCore,
  header,
  MEMBER_ID,
  roomEvent,
  row,
  textRow,
  thinkingRow,
} from "./testing";
import { CUT_MARK } from "./turnRows";
import { MAX_LOADS } from "./wholeRows";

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

  test("a long live text, a plan of 50 steps, a permission and an unknown row show whole", async () => {
    const steps = Array.from({ length: 50 }, (_, index) => ({
      step: `Step ${index} ${"s".repeat(900)}`,
      status: "pending",
    }));
    const unknown = { data: "u".repeat(20_000) };
    const { core } = await open([
      running([
        row(0, "plan", { explanation: null, steps }),
        row(1, "permission", { approval: "a", tool: "Bash", decision: "denied", by: "human" }),
        row(2, "later_kind" as TranscriptEvent["kind"], unknown),
        call(3),
      ]),
    ]);
    const live = Array.from({ length: 3000 }, (_, index) => `line ${index}`).join("\n");
    await writes(core, live);
    const shown = [...box().querySelectorAll(".agent-plan-step bdi")].map(
      (item) => item.textContent,
    );
    expect(shown).toEqual(steps.map((item) => item.step));
    expect(box().querySelector('[data-unit="t1/1"]')?.textContent).toBe(
      "Permission Bash: denied by you",
    );
    expect(box().querySelector('[data-unit="t1/2"] pre')?.textContent).toBe(
      JSON.stringify(unknown),
    );
    expect(box().querySelector(".agent-message-live .agent-message-body")?.textContent).toBe(live);
  });

  test("the words about a missing part show for each kind of text", async () => {
    const cut = `${"x".repeat(1024)}…`;
    await open([
      turn("t1", {
        input: "",
        events: [
          row(0, "text", { text: `${"x".repeat(9000)}${CUT_MARK}` }),
          row(1, "text", { parent: "none", text: `${"x".repeat(16_381)}…` }),
          row(2, "plan", { explanation: cut, steps: [{ step: cut, status: "pending" }] }),
          row(3, "error", { message: cut }),
          row(4, "tool_call", { id: "c", name: "webSearch", input: { query: cut } }),
        ],
      }),
    ]);
    const words = (key: string) =>
      box().querySelectorAll(`[data-unit="${key}"] .agent-missing`).length;
    expect(["t1/0", "t1/1", "t1/2", "t1/3", "t1/4"].map(words)).toEqual([1, 1, 2, 1, 1]);
  });

  test("a short value with white space at its start or its end has its own box, with each space", async () => {
    await open([
      turn("t1", {
        input: "",
        events: [
          row(0, "tool_call", {
            id: "c",
            name: "Edit",
            input: {
              old_string: "        return total",
              new_string: "    return total",
              only_spaces: "    ",
              tab: "\t",
              end: "return ",
              inside: "a  =  1",
            },
          }),
        ],
      }),
    ]);
    expect([...box().querySelectorAll("pre")].map((item) => item.textContent)).toEqual([
      "        return total",
      "    return total",
      "    ",
      "\t",
      "return ",
    ]);
    expect(box().querySelector(".agent-field-value")?.textContent).toBe("a  =  1");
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

/** #490. */
describe("the thinking summary", () => {
  const thinks = (core: FakeAgentCore, text: string) =>
    settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "thinking", { turnId: "t1", text }),
      }),
    );
  const SUMMARY = "**Check the range**\n\nI  read <b>the</b> file:\n    line\u200b 4\n";
  const SHOWN = "Check the range\n\nI  read <b>the</b> file:\n    line[U+200B] 4";

  test("shows open and whole in the order of the stream, as text only and not as a message", async () => {
    const long = "I look at it.\n".repeat(3000);
    await open([
      turn("t1", {
        input: "",
        events: [
          thinkingRow(0, SUMMARY),
          textRow(1, "I start."),
          thinkingRow(2, long),
          call(3),
          thinkingRow(4, "[link](https://example.com) # no title"),
        ],
      }),
    ]);
    const rows = [...box().querySelectorAll<HTMLElement>(".agent-rows > li")];
    expect(rows.map((item) => item.querySelector(".agent-thinking") !== null)).toEqual([
      true,
      false,
      true,
      false,
      true,
    ]);
    const texts = [...box().querySelectorAll(".agent-thinking-text")];
    expect(texts.map((item) => item.textContent)).toEqual([
      SHOWN,
      long.trimEnd(),
      "[link](https://example.com) # no title",
    ]);
    expect([...box().querySelectorAll("strong")].map((item) => item.textContent)).toEqual([
      "Check the range\n",
    ]);
    expect(box().querySelector("b, a, h1")).toBeNull();
    // It says that it is a summary, and it is no message.
    expect(rows[0]?.textContent).toBe(`Thinking (summary)${SHOWN}`);
    expect(rows[0]?.querySelector(".agent-message")).toBeNull();
    expect(rows[0]?.textContent).not.toContain("impl");
  });

  test("shows live, then as the stored row with the same text, and the text after it stays", async () => {
    const { core } = await open([running([call(0)])]);
    await thinks(core, "**Check the");
    const live = () => box().querySelector(".agent-thinking-live");
    expect(live()?.textContent).toBe("impl is thinkingCheck the");
    expect(live()?.textContent).not.toContain("…");
    expect(live()?.getAttribute("aria-live")).toBe("off");
    await thinks(core, SUMMARY.slice(11));
    expect(live()?.querySelector(".agent-thinking-text")?.textContent).toBe(SHOWN);
    await writes(core, "I start.");
    // The thinking ended, and its row did not come yet.
    expect(live()?.textContent).toBe(`Thinking (summary)${SHOWN}`);
    expect(box().querySelector(".agent-message-live")?.textContent).toContain("I start.");
    await settle(() => core.answer("readTurn", running([thinkingRow(1, SUMMARY)])));
    expect(live()).toBeNull();
    expect(
      [...box().querySelectorAll(".agent-thinking-text")].map((item) => item.textContent),
    ).toEqual([SHOWN]);
    expect(box().querySelector(".agent-message-live")?.textContent).toBe("impl is writingI start.");
  });

  test("a turn with no thinking, and a summary with no visible character, show nothing special", async () => {
    const { core } = await open([running([textRow(0, "I start."), call(1)])]);
    await thinks(core, "\n\n");
    expect(box().querySelector(".agent-thinking")).toBeNull();
    expect(box().textContent).not.toMatch(/thinking/i);
  });

  test("a very long live text says how much of it does not show", async () => {
    const { core } = await open([running([call(0)])]);
    await thinks(core, "x".repeat(LIVE_LIMIT + 10));
    const live = box().querySelector(".agent-thinking-live");
    const text = live?.querySelector(".agent-thinking-text")?.textContent ?? "";
    expect(live?.querySelector(".agent-missing")?.textContent).toContain(
      `The first ${(LIVE_LIMIT + 10 - text.length).toLocaleString("en-US")} characters`,
    );
  });
});

describe("the live follow", () => {
  test("a running turn shows its live text, then the stored rows", async () => {
    const { core } = await open([running([textRow(0, "I start."), call(1)])]);
    await writes(core, "Now I ");
    await writes(core, "write.");
    const live = box().querySelector(".agent-message-live");
    expect(live?.textContent).toBe("impl is writingNow I write.");
    expect(live?.getAttribute("aria-live")).toBe("off");
    await addRows(core, [textRow(2, "Now I write."), call(3)]);
    expect(box().querySelector(".agent-message-live")).toBeNull();
    expect(unitKeys()).toEqual(["t1/head", "t1/0", "t1/1", "t1/2", "t1/3"]);
  });

  test("#515: a lost live text says so in words until the part comes whole", async () => {
    const { core } = await open([running([call(0)])]);
    await writes(core, "one ");
    // The full lane of the core dropped "two ": a mark with no text comes.
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "text", { turnId: "t1", text: null, lost: 1 }),
      }),
    );
    await writes(core, "three");
    const live = () => box().querySelector(".agent-message-live");
    expect(live()?.textContent).toContain(TEXTS.liveGap);
    await settle(() => core.answer("readTranscript", [running([call(0)])]));
    await settle(() => core.answer("readTurn", running([call(0)])));
    expect(core.openPartAsks).toEqual([MEMBER_ID, MEMBER_ID]);
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "text", { turnId: "t1", text: "one two three", whole: true }),
      }),
    );
    expect(live()?.textContent).toBe("impl is writingone two three");
  });

  test("#515: a lost start of a thinking summary shows the words with no text yet", async () => {
    const { core } = await open([running([call(0)])]);
    await settle(() =>
      core.emit({
        name: "member://activity",
        payload: activity(MEMBER_ID, "thinking", { turnId: "t1", text: null, lost: 1 }),
      }),
    );
    const live = box().querySelector(".agent-thinking-live");
    expect(live?.textContent).toContain(TEXTS.liveGap);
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
    // "Read again" reads the header, then the first page (review of PR #594).
    fireEvent.click(screen.getByRole("button", { name: "Read again" }));
    await settle(() => core.answer("getAgent", header()));
    await settle(() => core.answer("readTranscript", [turn("t1")]));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("article", { name: /Delivery/ })).toBeTruthy();
  });

  test("after a failed first page, no read starts by itself until the user asks again", async () => {
    const core = new FakeAgentCore();
    render(<AgentHistory member={IMPL} active={true} api={core.api} />);
    await settle(() => core.listen());
    await settle(() => core.answer("getAgent", header()));
    const reads = () => core.log.filter((name) => name === "readTranscript").length;
    expect(reads()).toBe(1);
    await settle(() => core.fail("readTranscript", new CoreError("database", "no database")));
    await settle();
    await settle();
    // Exactly one read: before, each failed read started the next one, with no end.
    expect(reads()).toBe(1);
    expect(core.waiting).toEqual([]);
    fireEvent.click(screen.getByRole("button", { name: "Read again" }));
    await settle(() => core.answer("getAgent", header()));
    expect(reads()).toBe(2);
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
  const end = () => Math.max(0, height() - 500);
  Object.defineProperties(element, {
    scrollHeight: { configurable: true, get: height },
    clientHeight: { configurable: true, get: () => 500 },
    scrollTop: {
      configurable: true,
      // A browser moves the view when the content gets shorter.
      get: () => {
        top = Math.min(top, end());
        return top;
      },
      set: (value: number) => {
        top = Math.min(Math.max(0, value), end());
      },
    },
  });
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    let y = 0;
    let size = 500;
    if (this === element.firstElementChild) {
      y = -element.scrollTop;
      size = height();
    }
    // A block in a unit has the size of the unit.
    const unit = this.closest("[data-unit]");
    if (unit !== null) {
      y = 40 - element.scrollTop;
      for (const item of units()) {
        size = heightOf(item.dataset.unit ?? "");
        if (item === unit) break;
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
    expect(screen.getByRole("button", { name: TEXTS.loading })).toBeTruthy();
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

  test("after a collapse of a large last block, the older rows come and stay", async () => {
    const write = (idx: number) =>
      row(idx, "tool_call", {
        id: `c${idx}`,
        name: "Write",
        input: { content: `${idx}`.repeat(300_000) },
      });
    const { core } = await open([running([write(0), write(1)])]);
    expect(unitKeys()).toEqual(["t1/1"]);
    const isOpen = (key: string) =>
      box().querySelector(`[data-unit="${key}"] .agent-collapse[aria-expanded="true"]`) !== null;
    layout((key) => (isOpen(key) ? 5000 : 60));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Collapse content" })));
    // The page is shorter than the box, so the older row comes with no click.
    expect(unitKeys()).toContain("t1/0");
    await writes(core, "Now ");
    await scrollTo(box().scrollHeight);
    await writes(core, "I write.");
    expect(jump()).toBeNull();
    expect(unitKeys()).toContain("t1/0");
    expect(topOf("t1/0")).toBeLessThan(0);
  });

  test("Jump to newest drops the old rows of a long turn", async () => {
    const big = Array.from({ length: 60 }, (_, index) =>
      row(index, "tool_result", { id: `x${index}`, ok: true, summary: "x".repeat(16_000) }),
    );
    await open([running(big)]);
    const first = unitKeys()[0];
    layout(() => 1000);
    for (let step = 0; step < 10 && unitKeys()[0] !== "t1/head"; step += 1) await scrollTo(0);
    expect(unitKeys()).toHaveLength(61);
    const button = jump();
    if (button === null) throw new Error("no button");
    await settle(() => fireEvent.click(button));
    expect(unitKeys()[0]).toBe(first);
    expect(box().scrollTop).toBe(box().scrollHeight - 500);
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

/** #490: the page has only the first part of a long result. */
describe("a long tool result", () => {
  const output = (idx: number) => `result ${idx} `.repeat(4000);
  const cut = (idx: number) => cutResult(idx, `x${idx}`, output(idx));
  const whole = (idx: number) =>
    row(idx, "tool_result", { id: `x${idx}`, ok: true, summary: output(idx) });
  const textOf = (idx: number) =>
    box().querySelector(`[data-unit="t1/${idx}"] pre`)?.textContent ?? null;
  const answer = (core: FakeAgentCore) => {
    const [next] = core.waiting;
    if (next?.name !== "readTurnRow") throw new Error("no read of a row waits");
    const idx = next.args[2];
    return settle(() => core.answer("readTurnRow", whole(idx))).then(() => idx);
  };

  test("loads by itself near the visible area, in bounds, and shows whole with no click", async () => {
    const { core } = await open([running(Array.from({ length: 8 }, (_, idx) => cut(idx)))]);
    layout(() => 510);
    // jsdom has no layout at the first render.
    await writes(core, "Now ");
    // Five rows are near, and the nearest ones load first.
    expect(core.waiting).toEqual(
      [7, 6, 5, 4].map((idx) => ({ name: "readTurnRow", args: [MEMBER_ID, "t1", idx] })),
    );
    expect(core.waiting).toHaveLength(MAX_LOADS);
    expect(textOf(7)).toBe(output(7).slice(0, 16_384));
    expect(box().textContent).toContain("Loading the rest of this result: ");
    expect(box().textContent).not.toMatch(/\d more bytes]/);
    expect(await answer(core)).toBe(7);
    expect(textOf(7)).toBe(output(7));
    for (const idx of [6, 5, 4, 3]) expect(await answer(core)).toBe(idx);
    // The rows far above the view wait until the reader comes near.
    expect(core.waiting).toEqual([]);
    expect(textOf(1)).toBe(output(1).slice(0, 16_384));
    await scrollTo(1500);
    for (const idx of [2, 1]) expect(await answer(core)).toBe(idx);
    // The first row comes into the page near the top.
    await scrollTo(0);
    expect(await answer(core)).toBe(0);
    expect(textOf(0)).toBe(output(0));
    expect(box().textContent).not.toContain("Loading the rest");
    expect(box().querySelectorAll("[data-rest]")).toHaveLength(0);
  });

  test("a failed load shows its words, and Try again reads the row again", async () => {
    const { core } = await open([running([cut(0)])]);
    layout(() => 1000);
    await writes(core, "Now ");
    await settle(() => core.fail("readTurnRow", new CoreError("database", "no database")));
    expect(box().textContent).toContain("could not be read: ");
    expect(box().textContent).toContain("no database");
    // No new read by itself, and the first part stays.
    await writes(core, "I write.");
    expect(core.waiting).toEqual([]);
    expect(textOf(0)).toBe(output(0).slice(0, 16_384));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Try again" })));
    expect(document.activeElement).toBe(box());
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
    expect(await answer(core)).toBe(0);
    expect(textOf(0)).toBe(output(0));
  });

  test("the text that grows above the view does not move the view, also with a scroll event after it", async () => {
    const rows = Array.from({ length: 30 }, (_, index) =>
      index === 3 ? cut(3) : row(index, "steered", { text: `row ${index}` }),
    );
    const { core } = await open([running(rows)]);
    layout((key) => (key === "t1/3" && textOf(3) === output(3) ? 9000 : 100));
    await writes(core, "Now ");
    await scrollTo(1500);
    const before = topOf("t1/16");
    expect(await answer(core)).toBe(3);
    expect(topOf("t1/3")).toBeLessThan(-9000);
    expect(topOf("t1/16")).toBe(before);
    await settle(() => fireEvent.scroll(box()));
    expect(topOf("t1/16")).toBe(before);
    expect(jump()).not.toBeNull();
  });

  test("the text that grows after a move with no scroll event yet keeps the new place", async () => {
    const rows = Array.from({ length: 30 }, (_, index) =>
      index === 3 ? cut(3) : row(index, "steered", { text: `row ${index}` }),
    );
    const { core } = await open([running(rows)]);
    layout((key) => (key === "t1/3" && textOf(3) === output(3) ? 9000 : 100));
    await writes(core, "Now ");
    await scrollTo(1500);
    // A browser moves the view first and sends the event later.
    box().scrollTop = 1800;
    const before = topOf("t1/19");
    expect(await answer(core)).toBe(3);
    expect(topOf("t1/3")).toBeLessThan(-9000);
    expect(topOf("t1/19")).toBe(before);
  });

  test("a result above the limit of the driver has the true size of its missing part, in words", async () => {
    const { core } = await open([running([cut(0)])]);
    layout(() => 1000);
    await writes(core, "Now ");
    const limit = "y".repeat(262_144);
    await settle(() =>
      core.answer(
        "readTurnRow",
        row(0, "tool_result", { id: "x0", ok: true, summary: `${limit}\n[7654321 more bytes]` }),
      ),
    );
    expect(textOf(0)).toBe(limit);
    expect(box().textContent).toContain("7,654,321 bytes are not stored");
    expect(box().textContent).not.toContain("more bytes]");
  });

  test("a late answer after a change of the agent does nothing, and a hidden view reads no row", async () => {
    const { core, show } = await open([running([cut(0)])]);
    layout(() => 1000);
    await show(false);
    await writes(core, "Now ");
    await scrollTo(0);
    expect(core.waiting).toEqual([]);
    await show(true);
    expect(core.waiting.map((item) => item.name)).toEqual(["readTurnRow"]);
    cleanup();
    await answer(core);
    // `failOnConsoleErrors` sees each error.
    expect(core.waiting).toEqual([]);
  });

  test("a whole result leaves the memory when its row leaves the page", async () => {
    const big = (idx: number) => cutResult(idx, `x${idx}`, "z".repeat(262_144));
    const { core } = await open([running([big(0), big(1), big(2), big(3)])]);
    layout(() => 3000);
    await writes(core, "Now ");
    for (let step = 0; step < 10 && unitKeys()[0] !== "t1/head"; step += 1) await scrollTo(0);
    const reads = () =>
      core.calls.filter((item) => item.name === "readTurnRow" && item.args[2] === 0);
    while (core.waiting.length > 0) await answer(core);
    expect(reads()).toHaveLength(1);
    const button = jump();
    if (button === null) throw new Error("no button");
    await settle(() => fireEvent.click(button));
    expect(unitKeys()).not.toContain("t1/0");
    for (let step = 0; step < 10 && unitKeys()[0] !== "t1/head"; step += 1) await scrollTo(0);
    expect(reads()).toHaveLength(2);
  });
});

describe("the reads", () => {
  test("another agent ends the listener of the first one", async () => {
    const stop = vi.fn();
    const core = new FakeAgentCore();
    const api = { ...core.api, onCoreEvent: () => Promise.resolve(stop) };
    const view = render(<AgentHistory key="a" member={IMPL} active={true} api={api} />);
    await settle();
    expect(stop).not.toHaveBeenCalled();
    view.rerender(<AgentHistory key="b" member={IMPL} active={true} api={api} />);
    await settle();
    expect(stop).toHaveBeenCalledTimes(1);
  });

  test("the focus of the window reads the history again", async () => {
    const { core } = await open([turn("t1")]);
    expect(core.waiting).toEqual([]);
    await settle(() => fireEvent.focus(window));
    expect(core.waiting.map((item) => item.name)).toEqual(["getAgent"]);
    await settle(() => core.answer("getAgent", header()));
    expect(core.waiting.map((item) => item.name)).toEqual(["readTranscript"]);
  });
});

describe("a view that does not show", () => {
  test("older turns do not load while the chat shows", async () => {
    const page = Array.from({ length: PAGE_LIMIT }, (_, index) => turn(`t${index + 100}`));
    const { core, show } = await open(page);
    layout();
    await scrollTo(3000);
    await show(false);
    await scrollTo(100);
    expect(core.waiting).toEqual([]);
    await show(true);
    expect(core.waiting.map((item) => item.name)).toEqual(["readTranscript"]);
  });

  test("the reads go on, and the page changes when the view shows again", async () => {
    const { core, show } = await open([running([textRow(0, "I start.")])]);
    await show(false);
    await addRows(core, [row(1, "error", { message: "late" })]);
    expect(unitKeys()).toEqual(["t1/head", "t1/0"]);
    await show(true);
    expect(unitKeys()).toEqual(["t1/head", "t1/0", "t1/1"]);
  });
});
