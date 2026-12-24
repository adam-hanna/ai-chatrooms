// The transcript drawer (PRD 11.5; docs/design-m3.md, sections 13.4 and 13.5).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import { CoreError } from "../../core/errors";
import { deferred, member, turn, turns } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { TranscriptDrawer, type TranscriptDrawerProps } from "./TranscriptDrawer";
import { INPUT_LIMIT, MAX_SHOWN_TURNS, ROW_STEP, TEXT_LIMIT } from "./transcriptView";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function event(idx: number, kind: TranscriptEvent["kind"], payload: unknown): TranscriptEvent {
  return { idx, kind, payload: JSON.stringify(payload) };
}

function renderDrawer(change: Partial<TranscriptDrawerProps> = {}) {
  const props: TranscriptDrawerProps = {
    member: member("impl"),
    turns: turns(1, 2),
    fromStart: false,
    activity: null,
    onLoadOlder: vi.fn(() => Promise.resolve()),
    onMessage: vi.fn(),
    onClose: vi.fn(),
    ...change,
  };
  const view = render(<TranscriptDrawer {...props} />);
  return {
    ...view,
    props,
    update(next: Partial<TranscriptDrawerProps>) {
      Object.assign(props, next);
      view.rerender(<TranscriptDrawer {...props} />);
    },
  };
}

function turnBox(index: number): HTMLElement {
  const box = screen.getAllByRole("region")[index];
  if (box === undefined) throw new Error("no such turn");
  return box;
}

describe("the drawer", () => {
  test("names the member and takes the focus", () => {
    renderDrawer();
    const heading = screen.getByRole("heading", { level: 2 });
    expect(heading.textContent).toBe("Transcript of impl");
    expect(document.activeElement).toBe(heading);
  });

  // #459 (docs/design-agent-view.md, A2).
  test("Open in window opens the agent window, only when the call is given", async () => {
    const onOpenWindow = vi.fn(() => Promise.resolve());
    const { update } = renderDrawer();
    expect(screen.queryByRole("button", { name: "Open in window" })).toBeNull();
    update({ onOpenWindow });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open in window" })));
    expect(onOpenWindow).toHaveBeenCalledTimes(1);
  });

  test("Message this agent puts the name into the composer", () => {
    const { props } = renderDrawer();
    fireEvent.click(screen.getByRole("button", { name: "Message this agent" }));
    expect(props.onMessage).toHaveBeenCalledWith("impl");
  });

  test("a removed member has no Message this agent", () => {
    renderDrawer({ member: member("impl", { removed: true }) });
    expect(screen.queryByRole("button", { name: "Message this agent" })).toBeNull();
  });

  test("Close and Escape close it", () => {
    const { props } = renderDrawer();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    fireEvent.keyDown(screen.getByRole("heading", { level: 2 }), { key: "Escape" });
    expect(props.onClose).toHaveBeenCalledTimes(2);
  });

  test("no turn: reading, then no turns", () => {
    const { update } = renderDrawer({ turns: [], fromStart: false });
    expect(screen.getByText("Reading the transcript…")).toBeTruthy();
    update({ fromStart: true });
    expect(screen.getByText("This agent has no turns yet.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Load older turns" })).toBeNull();
  });
});

describe("Load older turns", () => {
  test("reads the next page, busy until the reply", async () => {
    const reply = deferred<void>();
    const onLoadOlder = vi.fn(() => reply.promise);
    renderDrawer({ onLoadOlder });
    const button = screen.getByRole("button", { name: "Load older turns" });
    fireEvent.click(button);
    fireEvent.click(button);
    expect(onLoadOlder).toHaveBeenCalledTimes(1);
    expect(button.textContent).toBe("Loading…");
    await settle(() => reply.resolve());
    expect(button.textContent).toBe("Load older turns");
  });

  test("a failed read shows its text", async () => {
    renderDrawer({ onLoadOlder: () => Promise.reject(new CoreError("internal", "db locked")) });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Load older turns" })));
    expect(screen.getByRole("alert").textContent).toBe(
      "The older turns could not be read: db locked",
    );
  });

  test("no button when the first turn is in the list", () => {
    renderDrawer({ fromStart: true });
    expect(screen.queryByRole("button", { name: "Load older turns" })).toBeNull();
    expect(screen.getByText("The first turn of the agent.")).toBeTruthy();
  });

  test("older turns come before the newer ones", () => {
    const { update } = renderDrawer({ turns: turns(3, 4) });
    update({ turns: [...turns(1, 2), ...turns(3, 4)] });
    expect(screen.getAllByRole("region")).toHaveLength(4);
  });
});

describe("a switch of the member", () => {
  test("a late reply of Load older for the earlier member changes nothing", async () => {
    const read = deferred<void>();
    const { update } = renderDrawer({ onLoadOlder: () => read.promise });
    fireEvent.click(screen.getByRole("button", { name: "Load older turns" }));
    expect(screen.getByRole("button", { name: "Loading…" })).toBeTruthy();
    update({ member: member("lead"), turns: turns(5, 6) });
    expect(screen.getByRole("button", { name: "Load older turns" })).toBeTruthy();
    await settle(() => read.reject(new CoreError("internal", "read of impl failed")));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("button", { name: "Load older turns" })).toBeTruthy();
    expect(screen.getByRole("heading", { level: 2 }).textContent).toBe("Transcript of lead");
  });

  test("an error of the earlier member goes away", async () => {
    const { update } = renderDrawer({
      onLoadOlder: () => Promise.reject(new CoreError("internal", "failed")),
    });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Load older turns" })));
    expect(screen.getByRole("alert")).toBeTruthy();
    update({ member: member("lead") });
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("the focus", () => {
  test("goes back to the button that opened the drawer at the close", () => {
    const opener = document.createElement("button");
    opener.textContent = "Transcript";
    document.body.append(opener);
    opener.focus();
    const { unmount } = renderDrawer();
    expect(document.activeElement).toBe(screen.getByRole("heading", { level: 2 }));
    unmount();
    expect(document.activeElement).toBe(opener);
    opener.remove();
  });
});

describe("the count of turns in the DOM", () => {
  function firstAndLast(): [string, string] {
    const boxes = document.querySelectorAll(".transcript-turns > li");
    return [
      boxes[0]?.getAttribute("data-turn") ?? "",
      boxes[boxes.length - 1]?.getAttribute("data-turn") ?? "",
    ];
  }

  test("each of 400 loaded turns shows on a walk to the oldest and back", () => {
    const total = 400;
    renderDrawer({ turns: turns(1, total), fromStart: true });
    const seenTurns = new Set<string>();
    const record = () => {
      expect(screen.getAllByRole("region").length).toBeLessThanOrEqual(MAX_SHOWN_TURNS);
      for (const item of document.querySelectorAll(".transcript-turns > li")) {
        seenTurns.add(item.getAttribute("data-turn") ?? "");
      }
    };
    record();
    expect(firstAndLast()).toEqual([`t${total - MAX_SHOWN_TURNS + 1}`, `t${total}`]);
    // To the oldest turn.
    for (;;) {
      const older = screen.queryByRole("button", { name: "Show older turns" });
      if (older === null) break;
      fireEvent.click(older);
      record();
      const back =
        screen.queryByRole("button", { name: "Show older turns" }) ??
        screen.getByRole("heading", { level: 2 });
      expect(document.activeElement).toBe(back);
    }
    expect(firstAndLast()).toEqual(["t1", `t${MAX_SHOWN_TURNS}`]);
    expect(seenTurns.size).toBe(total);
    // Back to the newest turn.
    for (;;) {
      const newer = screen.queryByRole("button", { name: "Show newer turns" });
      if (newer === null) break;
      fireEvent.click(newer);
      const after =
        screen.queryByRole("button", { name: "Show newer turns" }) ??
        screen.getByRole("heading", { level: 2 });
      expect(document.activeElement).toBe(after);
    }
    expect(firstAndLast()).toEqual([`t${total - MAX_SHOWN_TURNS + 1}`, `t${total}`]);
  });

  test("Load older shows at the oldest loaded turn, and the turns it reads show", async () => {
    const many = turns(100, 100 + MAX_SHOWN_TURNS + 19);
    const { update } = renderDrawer({ turns: many });
    expect(screen.queryByRole("button", { name: "Load older turns" })).toBeNull();
    expect(screen.getByText(/20 older turns are loaded and not shown/)).toBeTruthy();
    while (screen.queryByRole("button", { name: "Show older turns" }) !== null) {
      fireEvent.click(screen.getByRole("button", { name: "Show older turns" }));
    }
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Load older turns" })));
    update({ turns: [...turns(1, 10), ...many] });
    expect(firstAndLast()[0]).toBe("t1");
    expect(screen.getByText(/30 newer turns are not shown/)).toBeTruthy();
  });
});

describe("a turn", () => {
  test("the header, the input folded, and the usage", () => {
    renderDrawer({
      turns: [
        turn("t1", {
          trigger: "handoff",
          state: "interrupted",
          input: "the input text",
          contextTokens: 41_000,
          inputTokens: 1200,
          outputTokens: 300,
        }),
      ],
    });
    const box = turnBox(0);
    expect(within(box).getByRole("heading", { level: 3 }).textContent).toContain(
      "Handoff note · Stopped",
    );
    expect(box.textContent).toContain("context 41k, in 1.2k, out 300 tokens");
    expect(within(box).queryByText("the input text")).toBeNull();
    const show = within(box).getByRole("button", { name: /Show input/ });
    expect(show.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(show);
    expect(show.getAttribute("aria-expanded")).toBe("true");
    expect(within(box).getByText("the input text")).toBeTruthy();
  });

  test("text, a tool call with its input and result folded, permission and error rows", () => {
    renderDrawer({
      turns: [
        turn("t1", {
          events: [
            event(0, "text", { text: "I read the file." }),
            event(1, "tool_call", { id: "c1", name: "Read", input: { file_path: "a.rs" } }),
            event(2, "tool_result", { id: "c1", ok: false, summary: "no such file" }),
            event(3, "permission", {
              approval: "a",
              tool: "Bash",
              decision: "denied",
              by: "human",
            }),
            event(4, "error", { message: "the CLI stopped", kind: "other", recoverable: false }),
          ],
        }),
      ],
    });
    const box = turnBox(0);
    expect(within(box).getByText("I read the file.")).toBeTruthy();
    const items = within(box).getAllByRole("listitem");
    expect(items[1]?.textContent).toContain("Tool Read · failed");
    expect(within(box).queryByText(/a\.rs/)).toBeNull();
    expect(within(box).queryByText("no such file")).toBeNull();
    fireEvent.click(within(items[1] as HTMLElement).getByRole("button", { name: /Show input/ }));
    fireEvent.click(within(items[1] as HTMLElement).getByRole("button", { name: /Show result/ }));
    expect(within(box).getByText(/"file_path": "a\.rs"/)).toBeTruthy();
    expect(within(box).getByText("no such file")).toBeTruthy();
    expect(items[2]?.textContent).toBe("Permission Bash: denied by you");
    expect(items[3]?.textContent).toContain("the CLI stopped");
  });

  test("a bus tool has its own style", () => {
    renderDrawer({
      turns: [
        turn("t1", {
          events: [
            event(0, "tool_call", { id: "c", name: "mcp__room__send", input: {} }),
            event(1, "tool_call", { id: "d", name: "Bash", input: {} }),
          ],
        }),
      ],
    });
    const [bus, other] = within(turnBox(0)).getAllByRole("listitem");
    expect(bus?.firstElementChild?.classList.contains("transcript-bus")).toBe(true);
    expect(bus?.textContent).toContain("Bus tool");
    expect(other?.firstElementChild?.classList.contains("transcript-bus")).toBe(false);
  });

  test("a long turn shows its rows in steps", () => {
    const events = Array.from({ length: ROW_STEP + 5 }, (_, index) =>
      event(index, "text", { text: `row ${index}` }),
    );
    renderDrawer({ turns: [turn("t1", { events })] });
    const box = turnBox(0);
    expect(within(box).getAllByRole("listitem")).toHaveLength(ROW_STEP);
    fireEvent.click(within(box).getByRole("button", { name: "Show more rows (5 not shown)" }));
    expect(within(box).getAllByRole("listitem")).toHaveLength(ROW_STEP + 5);
  });
});

describe("hostile and long text", () => {
  test("raw HTML shows as text, never as markup", () => {
    const html = '<img src=x onerror="alert(1)"><script>alert(2)</script>';
    renderDrawer({
      member: member("impl", { name: "<b>impl</b>" }),
      turns: [
        turn("t1", {
          input: html,
          events: [
            event(0, "text", { text: html }),
            event(1, "tool_call", { id: "c", name: "<i>tool</i>", input: { command: html } }),
            event(2, "permission", { approval: null, tool: html, decision: "open", by: "app" }),
          ],
        }),
      ],
    });
    for (const button of screen.getAllByRole("button", { name: /Show/ })) {
      fireEvent.click(button);
    }
    expect(document.querySelector("img, script, b, i")).toBeNull();
    expect(screen.getByRole("heading", { level: 2 }).textContent).toBe("Transcript of <b>impl</b>");
    expect(screen.getAllByText(html, { exact: false }).length).toBeGreaterThan(0);
  });

  test("a hidden character in a tool name shows as a code point", () => {
    renderDrawer({
      member: member("impl", { state: "running" }),
      activity: { turnId: "t", text: "", tool: "Ba\u200Bsh" },
      turns: [
        turn("t1", {
          events: [
            event(0, "tool_call", { id: "c", name: "Re\u202Ead", input: {} }),
            event(1, "permission", {
              approval: null,
              tool: "W\u200Brite",
              decision: "open",
              by: "app",
            }),
          ],
        }),
      ],
    });
    expect(screen.getByText("Re[U+202E]ad")).toBeTruthy();
    expect(screen.getByText("W[U+200B]rite")).toBeTruthy();
    expect(screen.getByText("Ba[U+200B]sh")).toBeTruthy();
  });

  test("hidden characters show as code points", () => {
    renderDrawer({
      turns: [turn("t1", { events: [event(0, "text", { text: "safe‮txt.exe" })] })],
    });
    expect(screen.getByText("safe[U+202E]txt.exe")).toBeTruthy();
  });

  test("a long text and a long input are cut, with the count of the rest", () => {
    renderDrawer({
      turns: [
        turn("t1", {
          input: "i".repeat(INPUT_LIMIT + 7),
          events: [event(0, "text", { text: "t".repeat(TEXT_LIMIT + 3) })],
        }),
      ],
    });
    expect(screen.getByText("3 more characters are not shown.")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /Show input/ }));
    expect(screen.getByText("7 more characters are not shown.")).toBeTruthy();
  });
});

describe("the live turn", () => {
  test("shows the newest text and the tool while the member runs", () => {
    const { update } = renderDrawer({
      member: member("impl", { state: "running" }),
      activity: { turnId: "t3", text: `${"a".repeat(5000)}END`, tool: "Bash" },
    });
    const live = screen.getByRole("region", { name: "Live turn" });
    expect(live.textContent).toContain("Tool Bash");
    expect(live.textContent).toContain("END");
    expect(live.textContent).toContain("earlier characters are not shown.");
    update({ member: member("impl", { state: "idle" }) });
    expect(screen.queryByRole("region", { name: "Live turn" })).toBeNull();
  });
});
