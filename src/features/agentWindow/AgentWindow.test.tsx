// The view of the agent window (#459, docs/design-agent-view.md, sections
// 3.4, 4.2 and 4.3).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test } from "vitest";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { activity, member, ROOM_ID, summary, turn } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { AgentWindow, TEXTS } from "./AgentWindow";
import { FakeAgentCore, header, MEMBER_ID, row, textRow } from "./testing";
import { UNKNOWN_WINDOW_TEXT, WindowRoot } from "./WindowRoot";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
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
      screen.getAllByRole("region").map((box) => box.getAttribute("aria-labelledby") !== null),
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
      events: [textRow(0, "Looking.")],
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
      core.emit({ name: "member://changed", payload: member(MEMBER_ID, { name: "impl" }) }),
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
      core.emit({ name: "member://changed", payload: member(MEMBER_ID, { name: "impl" }) }),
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
