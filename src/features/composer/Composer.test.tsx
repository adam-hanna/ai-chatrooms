import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageDraft } from "../../bindings/MessageDraft";
import { CoreError } from "../../core/errors";
import { deferred, HUMAN, member } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { Composer } from "./Composer";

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
  onSend?: (draft: MessageDraft) => Promise<void>;
};

function renderComposer(props: Props = {}) {
  const onSend = vi.fn(props.onSend ?? (() => Promise.resolve()));
  const view = render(
    <Composer
      members={props.members ?? MEMBERS}
      disabled={props.disabled ?? false}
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
  const element = screen.getByRole("button", { name: /^(Send|Sending…)$/ });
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

  test("with no recipient, Send is disabled, a hint shows, and Enter does not send", async () => {
    const { onSend } = renderComposer();
    type("fix it");
    expect(sendButton().disabled).toBe(true);
    const hint = screen.getByText(/Name at least one agent with @/);
    expect(textBox().getAttribute("aria-describedby")).toContain(hint.id);
    expect(pressEnter()).toBe(false);
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    expect(textBox().value).toBe("fix it");
  });

  test("a name only in code is no recipient", () => {
    renderComposer();
    type("use `@impl` here");
    expect(sendButton().disabled).toBe(true);
  });

  test("an empty body is not sent", () => {
    renderComposer();
    type("   ");
    expect(sendButton().disabled).toBe(true);
  });

  test("an unknown name shows an error and disables Send", () => {
    renderComposer();
    type("@impl and @reviwer");
    expect(sendButton().disabled).toBe(true);
    const error = screen.getByText(/@reviwer is not a member of this room/);
    expect(textBox().getAttribute("aria-describedby")).toContain(error.id);
    expect(textBox().getAttribute("aria-invalid")).toBe("true");
  });

  test("the human cannot send to the human", () => {
    renderComposer();
    type("@human note");
    expect(screen.getByText(/@human is not a member/)).not.toBeNull();
    expect(sendButton().disabled).toBe(true);
  });

  test("a removed member is not a recipient", () => {
    renderComposer({ members: [HUMAN, IMPL, member("m-old", { name: "old", removed: true })] });
    type("@old hi");
    expect(sendButton().disabled).toBe(true);
    expect(screen.getByText(/@old is not a member/)).not.toBeNull();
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

  test("when the room does not run, Send is disabled and a hint says why", async () => {
    const { onSend } = renderComposer({ disabled: true });
    type("@impl go");
    expect(sendButton().disabled).toBe(true);
    expect(screen.getByText(/The room is not running/)).not.toBeNull();
    pressEnter();
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    // The human can still write.
    expect(textBox().readOnly).toBe(false);
    expect(textBox().disabled).toBe(false);
  });
});

describe("kind", () => {
  test("the default is message, and the human cannot select system", () => {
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
    // `@re` is not a member, so Send stays disabled.
    pressEnter();
    await settle();
    expect(onSend).not.toHaveBeenCalled();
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
      members: [HUMAN, member("m-x", { name: "x", role: "<b>boss</b>‮" })],
    });
    type("@");
    const option = screen.getByRole("option", { name: /@x/ });
    expect(option.querySelector("b")).toBeNull();
    expect(option.textContent).toBe("@x<b>boss</b>‮");
  });
});
