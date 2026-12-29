import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageDraft } from "../../bindings/MessageDraft";
import { CoreError } from "../../core/errors";
import { deferred, HUMAN, member } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { Markdown } from "../markdown/Markdown";
import {
  Composer,
  DISABLED_TEXT,
  NO_RECIPIENT_TEXT,
  SEND_TIME_LIMIT_MS,
  SEND_TIMEOUT_TEXT,
} from "./Composer";
import { tokensOf } from "./mentions";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

// The IDs differ from the names, so that a test sees which one the draft has.
const IMPL = member("m-impl", { name: "impl", role: "implementer" });
const REVIEWER = member("m-rev", { name: "reviewer", role: "reviewer" });
const MEMBERS = [HUMAN, IMPL, REVIEWER];

type Props = {
  members?: MemberView[];
  disabled?: boolean;
  roomRunning?: boolean;
  onSend?: (draft: MessageDraft) => Promise<void>;
};

function renderComposer(props: Props = {}) {
  const onSend = vi.fn(props.onSend ?? (() => Promise.resolve()));
  const view = render(
    <Composer
      members={props.members ?? MEMBERS}
      disabled={props.disabled ?? false}
      roomRunning={props.roomRunning ?? props.disabled !== true}
      onSend={onSend}
    />,
  );
  return { ...view, onSend };
}

function textBox(): HTMLTextAreaElement {
  const element = screen.getByLabelText("Message");
  if (!(element instanceof HTMLTextAreaElement)) {
    throw new Error("the message box is not a text area");
  }
  return element;
}

function sendButton(): HTMLButtonElement {
  const element = screen.getByRole("button", { name: /^(Send|Sending…|Send again)$/ });
  if (!(element instanceof HTMLButtonElement)) {
    throw new Error("no send button");
  }
  return element;
}

/** Types `value` with the caret at its end, as a user does. */
function type(value: string): void {
  const box = textBox();
  act(() => box.focus());
  fireEvent.change(box, { target: { value } });
}

function pressEnter(init: KeyboardEventInit & { keyCode?: number } = {}): boolean {
  return fireEvent.keyDown(textBox(), { key: "Enter", ...init });
}

/** The text of the "To" line. */
function toLine(): string {
  return screen.getByText(/^To: /).textContent ?? "";
}

function options(): string[] {
  const list = screen.queryByRole("listbox", { name: "Members" });
  if (list === null) {
    return [];
  }
  return within(list)
    .getAllByRole("option")
    .map((option) => option.textContent ?? "");
}

describe("send", () => {
  test("Enter sends the draft and clears the text", async () => {
    const { onSend } = renderComposer();
    type("@impl fix it");
    expect(pressEnter()).toBe(false);
    await settle();
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(onSend).toHaveBeenCalledWith({
      to: ["impl"],
      body: "@impl fix it",
      kind: "message",
      replyTo: null,
      urgent: false,
    });
    expect(textBox().value).toBe("");
    expect(document.activeElement).toBe(textBox());
  });

  test("the draft has `to` as member names, not member IDs, in the order of the text", async () => {
    const { onSend } = renderComposer();
    type("@reviewer check @impl and @all");
    fireEvent.click(sendButton());
    await settle();
    expect(onSend.mock.calls[0]?.[0]).toEqual({
      to: ["reviewer", "impl", "all"],
      body: "@reviewer check @impl and @all",
      kind: "message",
      replyTo: null,
      urgent: false,
    });
  });

  test("Shift+Enter does not send and keeps its default (a new line)", async () => {
    const { onSend } = renderComposer();
    type("@impl line one");
    expect(pressEnter({ shiftKey: true })).toBe(true);
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    expect(textBox().value).toBe("@impl line one");
  });

  test.each([
    ["isComposing", { isComposing: true }],
    ["key code 229 (WebKit after compositionend)", { keyCode: 229 }],
  ])("Enter during an input method composition (%s) does not send", async (_, init) => {
    const { onSend } = renderComposer();
    type("@impl 日本");
    expect(pressEnter(init)).toBe(true);
    await settle();
    expect(onSend).not.toHaveBeenCalled();
  });

  test("Enter between compositionstart and compositionend does not send", async () => {
    const { onSend } = renderComposer();
    type("@impl 日本");
    fireEvent.compositionStart(textBox());
    pressEnter();
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    fireEvent.compositionEnd(textBox());
    pressEnter();
    await settle();
    expect(onSend).toHaveBeenCalledTimes(1);
  });

  test("with no recipient, Send is disabled, the To line says why, and Enter does not send", async () => {
    const { onSend } = renderComposer();
    type("fix it");
    expect(sendButton().disabled).toBe(true);
    expect(toLine()).toBe(
      "To: nobody. Name an agent with @, or use @all. This room has no moderator.",
    );
    const line = screen.getByText(/^To: nobody/);
    expect(textBox().getAttribute("aria-describedby")).toContain(line.id);
    expect(sendButton().getAttribute("aria-describedby")).toBe(line.id);
    expect(pressEnter()).toBe(false);
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    expect(textBox().value).toBe("fix it");
  });

  test("the To line shows the recipients and changes with the text", () => {
    renderComposer();
    type("@impl look");
    expect(toLine()).toBe("To: impl.");
    type("@impl look, @reviewer check");
    expect(toLine()).toBe("To: impl, reviewer.");
    type("@impl and @all");
    expect(toLine()).toBe("To: all agents.");
  });

  test("a name only in code is no recipient", () => {
    renderComposer();
    type("use `@impl` here");
    expect(sendButton().disabled).toBe(true);
    expect(toLine()).toMatch(/^To: nobody/);
  });

  test("an empty body is not sent", () => {
    renderComposer();
    type("   ");
    expect(sendButton().disabled).toBe(true);
  });

  test("a backtick in an earlier paragraph does not drop a recipient (review P1 3)", async () => {
    const { onSend } = renderComposer();
    type("@reviewer what does the ` in line 3 do?\n\n@impl please fix `parse()`");
    expect(toLine()).toBe("To: reviewer, impl.");
    pressEnter();
    await settle();
    expect(onSend.mock.calls[0]?.[0].to).toEqual(["reviewer", "impl"]);
  });

  test("a probably wrong name gets a warning but does not block Send", async () => {
    const { onSend } = renderComposer();
    type("@impl and @reviwer");
    expect(sendButton().disabled).toBe(false);
    const warning = screen.getByText(/@reviwer \(did you mean @reviewer\?\)/);
    expect(textBox().getAttribute("aria-describedby")).toContain(warning.id);
    expect(toLine()).toBe("To: impl.");
    pressEnter();
    await settle();
    expect(onSend.mock.calls[0]?.[0].to).toEqual(["impl"]);
  });

  test("a token that is not a name is listed, and does not block Send (review P2 3)", () => {
    renderComposer();
    type("@impl run pnpm add @types/node and meet @5pm");
    expect(sendButton().disabled).toBe(false);
    expect(toLine()).toBe("To: impl. Not members, so not recipients: @5pm.");
    expect(screen.queryByText(/did you mean/)).toBeNull();
  });

  test("the human is not a recipient", () => {
    renderComposer();
    type("@human note");
    expect(sendButton().disabled).toBe(true);
    expect(toLine()).toMatch(/Not members, so not recipients: @human\.$/);
  });

  test("a removed member is not a recipient", () => {
    renderComposer({ members: [HUMAN, IMPL, member("m-old", { name: "old", removed: true })] });
    type("@old hi");
    expect(sendButton().disabled).toBe(true);
    expect(toLine()).toMatch(/@old\.$/);
  });

  test("an FYI needs no recipient: it is stored only (PRD 7.2 rule 2)", async () => {
    const { onSend } = renderComposer();
    fireEvent.change(screen.getByLabelText("Kind"), { target: { value: "fyi" } });
    type("note for the log");
    expect(toLine()).toBe("To: nobody. An FYI is stored only: no agent gets it.");
    expect(sendButton().disabled).toBe(false);
    pressEnter();
    await settle();
    expect(onSend).toHaveBeenCalledWith({
      to: [],
      body: "note for the log",
      kind: "fyi",
      replyTo: null,
      urgent: false,
    });
  });

  test("an FYI with a name says that the agent does not get it", () => {
    renderComposer();
    fireEvent.change(screen.getByLabelText("Kind"), { target: { value: "fyi" } });
    type("@impl status: green");
    expect(toLine()).toBe("To: nobody. An FYI is stored only: no agent gets it. Named: impl.");
  });

  test("a rejected send keeps the text, shows the message, and gives the focus back", async () => {
    const { onSend } = renderComposer({
      onSend: () => Promise.reject(new CoreError("invalid", "the body is empty")),
    });
    type("@impl fix it");
    pressEnter();
    await settle();
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(textBox().value).toBe("@impl fix it");
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toBe("the body is empty");
    expect(textBox().getAttribute("aria-describedby")).toContain(alert.id);
    expect(textBox().getAttribute("aria-invalid")).toBe("true");
    expect(document.activeElement).toBe(textBox());
    // A change of the text clears the error.
    type("@impl fix it now");
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("a rejection that is not a CoreError also shows its text", async () => {
    renderComposer({
      onSend: () => Promise.reject({ kind: "unavailable", message: "the hub stopped" }),
    });
    type("@impl go");
    pressEnter();
    await settle();
    expect(screen.getByRole("alert").textContent).toBe("the hub stopped");
  });

  test("an error text with markup shows as text", async () => {
    renderComposer({
      onSend: () => Promise.reject(new CoreError("invalid", '<img src=x onerror="alert(1)">')),
    });
    type("@impl go");
    pressEnter();
    await settle();
    const alert = screen.getByRole("alert");
    expect(alert.querySelector("img")).toBeNull();
    expect(alert.textContent).toBe('<img src=x onerror="alert(1)">');
  });

  test("while onSend runs, the controls are disabled and a second send does nothing", async () => {
    const answer = deferred<void>();
    const { onSend } = renderComposer({ onSend: () => answer.promise });
    type("@impl go");
    pressEnter();
    await settle();
    expect(sendButton().disabled).toBe(true);
    expect(sendButton().textContent).toBe("Sending…");
    expect(textBox().readOnly).toBe(true);
    expect(screen.getByLabelText("Kind")).toHaveProperty("disabled", true);
    pressEnter();
    fireEvent.click(sendButton());
    fireEvent.submit(screen.getByRole("form", { name: "Composer" }));
    await settle();
    expect(onSend).toHaveBeenCalledTimes(1);
    await settle(() => answer.resolve());
    expect(textBox().value).toBe("");
    expect(textBox().readOnly).toBe(false);
  });

  test("two Enter keys before a render send once", async () => {
    const { onSend } = renderComposer();
    type("@impl go");
    // One `act` for both keys: React renders after the second key, so the
    // state `sending` is not yet set when the second key arrives.
    act(() => {
      pressEnter();
      pressEnter();
    });
    await settle();
    expect(onSend).toHaveBeenCalledTimes(1);
  });

  test("a send with the button gives the focus back to the text box", async () => {
    renderComposer();
    type("@impl go");
    act(() => sendButton().focus());
    fireEvent.click(sendButton());
    await settle();
    expect(textBox().value).toBe("");
    expect(document.activeElement).toBe(textBox());
  });

  test("when the room is closed, Send is disabled and a hint says why", async () => {
    const { onSend } = renderComposer({ disabled: true });
    type("@impl go");
    expect(sendButton().disabled).toBe(true);
    expect(screen.getByText(DISABLED_TEXT)).not.toBeNull();
    pressEnter();
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    // The human can still write.
    expect(textBox().readOnly).toBe(false);
    expect(textBox().disabled).toBe(false);
  });
});

describe("the moderator (PRD 7.2 rule 4, design-m2 11.4)", () => {
  const LEAD = member("m-lead", { name: "lead", role: "lead", isModerator: true });

  test("with a moderator, no recipient goes to the moderator, and Send sends an empty to", async () => {
    const { onSend } = renderComposer({ members: [HUMAN, LEAD, IMPL, REVIEWER] });
    type("who takes this?");
    expect(toLine()).toBe(
      "To: the moderator, lead. With no name, the message goes to the moderator.",
    );
    expect(screen.getByText(/^To: /).className).not.toContain("composer-to-none");
    expect(sendButton().disabled).toBe(false);
    pressEnter();
    await settle();
    expect(onSend).toHaveBeenCalledWith({
      to: [],
      body: "who takes this?",
      kind: "message",
      replyTo: null,
      urgent: false,
    });
  });

  test("with a moderator, a name still sends to that name only", async () => {
    const { onSend } = renderComposer({ members: [HUMAN, LEAD, IMPL, REVIEWER] });
    type("@impl fix it");
    expect(toLine()).toBe("To: impl.");
    pressEnter();
    await settle();
    expect(onSend).toHaveBeenCalledWith(expect.objectContaining({ to: ["impl"] }));
  });

  test("@all is in the list with a moderator too, and names each agent", async () => {
    const { onSend } = renderComposer({ members: [HUMAN, LEAD, IMPL, REVIEWER] });
    type("@a");
    expect(options()).toEqual(["@alleach agent"]);
    type("@all status?");
    expect(toLine()).toBe("To: all agents.");
    pressEnter();
    await settle();
    expect(onSend).toHaveBeenCalledWith(expect.objectContaining({ to: ["all"] }));
  });

  test("with no moderator, no recipient blocks Send (the M1 rule)", () => {
    renderComposer({ members: [HUMAN, { ...LEAD, isModerator: false }, IMPL] });
    type("who takes this?");
    expect(toLine()).toBe(NO_RECIPIENT_TEXT);
    expect(sendButton().disabled).toBe(true);
  });

  test("an FYI with a moderator is still stored only", async () => {
    const { onSend } = renderComposer({ members: [HUMAN, LEAD, IMPL] });
    type("for the record");
    fireEvent.change(screen.getByLabelText("Kind"), { target: { value: "fyi" } });
    expect(toLine()).toBe("To: nobody. An FYI is stored only: no agent gets it.");
    pressEnter();
    await settle();
    expect(onSend).toHaveBeenCalledWith(expect.objectContaining({ to: [], kind: "fyi" }));
  });
});

describe("kind", () => {
  test("the default is message, and the human cannot select system or decision (design-m5 15.5)", () => {
    renderComposer();
    const select = screen.getByLabelText("Kind");
    if (!(select instanceof HTMLSelectElement)) {
      throw new Error("Kind is not a select");
    }
    expect(select.value).toBe("message");
    expect([...select.options].map((option) => option.value)).toEqual([
      "message",
      "task",
      "question",
      "result",
      "fyi",
    ]);
  });

  test("the draft has the selected kind, and the kind goes back to message after a send", async () => {
    const { onSend } = renderComposer();
    fireEvent.change(screen.getByLabelText("Kind"), { target: { value: "task" } });
    type("@impl build it");
    pressEnter();
    await settle();
    expect(onSend.mock.calls[0]?.[0].kind).toBe("task");
    expect(screen.getByLabelText("Kind")).toHaveProperty("value", "message");
  });

  test("a failed send keeps the kind", async () => {
    renderComposer({ onSend: () => Promise.reject(new CoreError("invalid", "no")) });
    fireEvent.change(screen.getByLabelText("Kind"), { target: { value: "question" } });
    type("@impl why?");
    pressEnter();
    await settle();
    expect(screen.getByLabelText("Kind")).toHaveProperty("value", "question");
  });
});

describe("the list of names", () => {
  test("@ opens a list of the members and all, without the human", () => {
    renderComposer();
    type("hello @");
    expect(options()).toEqual(["@implimplementer", "@reviewerreviewer", "@alleach agent"]);
    expect(textBox().getAttribute("aria-controls")).toBe(
      screen.getByRole("listbox", { name: "Members" }).id,
    );
  });

  test("the list holds the names that start with the typed text", () => {
    renderComposer();
    type("@re");
    expect(options()).toEqual(["@reviewerreviewer"]);
    type("@x");
    expect(options()).toEqual([]);
  });

  test("Enter puts the name in the text and does not send", async () => {
    const { onSend } = renderComposer();
    type("ask @re");
    expect(pressEnter()).toBe(false);
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    expect(textBox().value).toBe("ask @reviewer ");
    expect(textBox().selectionStart).toBe("ask @reviewer ".length);
    expect(options()).toEqual([]);
  });

  test("the arrow keys move the selected name, and Tab puts it in the text", () => {
    renderComposer();
    type("@");
    const box = textBox();
    const list = () => screen.getByRole("listbox", { name: "Members" });
    const selected = () => within(list()).getByRole("option", { selected: true }).textContent;
    expect(selected()).toBe("@implimplementer");
    expect(box.getAttribute("aria-activedescendant")).toBe(
      within(list()).getByRole("option", { selected: true }).id,
    );
    fireEvent.keyDown(box, { key: "ArrowDown" });
    expect(selected()).toBe("@reviewerreviewer");
    fireEvent.keyDown(box, { key: "ArrowUp" });
    fireEvent.keyDown(box, { key: "ArrowUp" });
    expect(selected()).toBe("@alleach agent");
    fireEvent.keyDown(box, { key: "Tab" });
    expect(box.value).toBe("@all ");
  });

  test("Escape closes the list, and then Enter sends", async () => {
    const { onSend } = renderComposer();
    type("@impl go @re");
    fireEvent.keyDown(textBox(), { key: "Escape" });
    expect(options()).toEqual([]);
    expect(textBox().getAttribute("aria-activedescendant")).toBeNull();
    pressEnter();
    await settle();
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(onSend.mock.calls[0]?.[0].to).toEqual(["impl"]);
  });

  test("a click on a name puts it in the text and keeps the focus", () => {
    renderComposer();
    type("@");
    fireEvent.mouseDown(screen.getByRole("option", { name: /reviewer/ }));
    expect(textBox().value).toBe("@reviewer ");
    expect(document.activeElement).toBe(textBox());
  });

  test("a role with markup shows as text", () => {
    renderComposer({
      members: [HUMAN, member("m-x", { name: "x", role: "<b>boss</b>\u202e" })],
    });
    type("@");
    const option = screen.getByRole("option", { name: /@x/ });
    expect(option.querySelector("b")).toBeNull();
    expect(option.textContent).toBe("@x<b>boss</b>\u202e");
  });
});

describe("a send with no answer (review P2 4)", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  test("after the time limit, the composer is free, says so, and keeps the text", async () => {
    vi.useFakeTimers();
    const answer = deferred<void>();
    renderComposer({ onSend: () => answer.promise });
    type("@impl go");
    pressEnter();
    await settle();
    expect(textBox().readOnly).toBe(true);
    await settle(() => vi.advanceTimersByTime(SEND_TIME_LIMIT_MS - 1));
    expect(textBox().readOnly).toBe(true);
    await settle(() => vi.advanceTimersByTime(1));
    expect(textBox().readOnly).toBe(false);
    expect(sendButton().disabled).toBe(false);
    expect(screen.getByRole("alert").textContent).toBe(SEND_TIMEOUT_TEXT);
    expect(textBox().value).toBe("@impl go");
    expect(document.activeElement).toBe(textBox());
    // A late answer with the same text clears the text and the notice.
    await settle(() => answer.resolve());
    expect(textBox().value).toBe("");
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("after a change of the text, Enter sends again as usual", async () => {
    vi.useFakeTimers();
    const answer = deferred<void>();
    const { onSend } = renderComposer({ onSend: () => answer.promise });
    type("@impl go");
    pressEnter();
    await settle(() => vi.advanceTimersByTime(SEND_TIME_LIMIT_MS));
    type("@impl go now");
    expect(sendButton().textContent).toBe("Send");
    pressEnter();
    await settle();
    expect(onSend).toHaveBeenCalledTimes(2);
  });

  test("a late answer keeps a text that the human changed", async () => {
    vi.useFakeTimers();
    const answer = deferred<void>();
    renderComposer({ onSend: () => answer.promise });
    type("@impl go");
    pressEnter();
    await settle(() => vi.advanceTimersByTime(SEND_TIME_LIMIT_MS));
    type("@impl go now");
    await settle(() => answer.resolve());
    expect(textBox().value).toBe("@impl go now");
  });

  test("a second send is the choice of the human, and the first answer then changes nothing", async () => {
    vi.useFakeTimers();
    const first = deferred<void>();
    const second = deferred<void>();
    const answers = [first, second];
    const { onSend } = renderComposer({
      onSend: () => answers.shift()?.promise ?? Promise.resolve(),
    });
    type("@impl go");
    pressEnter();
    await settle(() => vi.advanceTimersByTime(SEND_TIME_LIMIT_MS));
    // One Enter does not send the same text again (review round 2, P3 3).
    pressEnter();
    await settle();
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(sendButton().textContent).toBe("Send again");
    fireEvent.click(sendButton());
    await settle();
    expect(onSend).toHaveBeenCalledTimes(2);
    await settle(() => first.reject(new CoreError("unavailable", "old answer")));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(textBox().readOnly).toBe(true);
    await settle(() => second.resolve());
    expect(textBox().value).toBe("");
    expect(textBox().readOnly).toBe(false);
  });
});

describe("the To line agrees with the send and with the timeline (property)", () => {
  const PIECES = [
    "@impl",
    "@reviewer",
    "@all",
    "@nobody",
    "@Impl",
    "@types/node",
    "`",
    "``",
    "\\`",
    "\\",
    "\n",
    "\n\n",
    "```\n",
    "~~~\n",
    "    ",
    "  ",
    "- ",
    "> ",
    "1. ",
    "word",
    " ",
    "*",
    "_",
    "a@b.c",
    "x.",
    "(",
    ")",
    "[",
    "]",
    "(u)",
    "<b>",
    "</b>",
    "<!--",
    "-->",
    "|",
    "#",
    ":",
    "www.x.y",
    "&#64;impl",
  ];
  const NAMES = ["impl", "reviewer", "all"];

  /** A small seeded random generator (mulberry32), so that a failure repeats. */
  function random(seed: number): () => number {
    let state = seed;
    return () => {
      state = (state + 0x6d2b79f5) | 0;
      let value = Math.imul(state ^ (state >>> 15), 1 | state);
      value = (value + Math.imul(value ^ (value >>> 7), 61 | value)) ^ value;
      return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
    };
  }

  /** The recipients that the timeline shows: names in the DOM text outside `code`. */
  function shownRecipients(body: string): string[] {
    const { container, unmount } = render(<Markdown body={body} />);
    const found: string[] = [];
    const walker = document.createTreeWalker(container, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
      const parent = node.parentElement;
      if (parent === null || parent.closest("code, .md-note") !== null) {
        continue;
      }
      for (const token of tokensOf(node.textContent ?? "")) {
        // The rule of the parser: a known name, or a known name and hyphens.
        const trimmed = token.replace(/-+$/, "");
        const name = NAMES.includes(token) ? token : NAMES.find((n) => n === trimmed);
        if (name !== undefined && !found.includes(name)) {
          found.push(name);
        }
      }
    }
    unmount();
    return found;
  }

  test("for 300 random drafts", { timeout: 60_000 }, async () => {
    const next = random(70);
    const { onSend } = renderComposer();
    for (let round = 0; round < 300; round += 1) {
      const count = 1 + Math.floor(next() * 24);
      let draft = "";
      for (let index = 0; index < count; index += 1) {
        draft += PIECES[Math.floor(next() * PIECES.length)] ?? "";
      }
      const expected = shownRecipients(draft);
      type(draft);
      const line = toLine();
      const label = JSON.stringify(draft);
      if (expected.length === 0) {
        expect(line, label).toMatch(/^To: nobody/);
        continue;
      }
      const names = expected.includes("all") ? "all agents" : expected.join(", ");
      expect(line.startsWith(`To: ${names}.`), `${label} ${line}`).toBe(true);
      if (draft.trim().length === 0) {
        continue;
      }
      onSend.mockClear();
      // The button, not Enter: when the draft ends in a name, Enter completes it.
      fireEvent.click(sendButton());
      await settle();
      expect(onSend.mock.calls[0]?.[0].to, label).toEqual(expected);
    }
  });
});
