// The composer in the phone form (docs/design-phone.md, section 14.2,
// "Composer"; phone issue 3.2): Enter makes a new line, only the button
// sends, and the recipients, the kind and "urgent" open as a sheet.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MessageDraft } from "../../bindings/MessageDraft";
import { deferred, HUMAN, member } from "../../state/testing";
import { chooseOption, failOnConsoleErrors, settle } from "../../state/testingDom";
import { PageGuardContext, SHEET_CLASS } from "../roomSettings/Modal";
import {
  Composer,
  PHONE_KEYS_TEXT,
  PHONE_OPTIONS_LABEL,
  PHONE_SEND_WAIT_TEXT,
  SEND_TIME_LIMIT_MS,
  SEND_TIMEOUT_TEXT,
  SENT_ANYWAY_KINDS,
} from "./Composer";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone" } };
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const IMPL = member("m-impl", { name: "impl", role: "implementer" });
const REVIEWER = member("m-rev", { name: "reviewer", role: "reviewer" });

function renderComposer(answer: () => Promise<void> = () => Promise.resolve()) {
  const onSend = vi.fn((_draft: MessageDraft) => answer());
  render(
    <Composer
      members={[HUMAN, IMPL, REVIEWER]}
      disabled={false}
      roomRunning={true}
      onSend={onSend}
    />,
  );
  return { onSend };
}

function textBox(): HTMLTextAreaElement {
  const element = screen.getByLabelText("Message");
  if (!(element instanceof HTMLTextAreaElement)) throw new Error("no text area");
  return element;
}

function type(value: string): void {
  const box = textBox();
  act(() => box.focus());
  fireEvent.change(box, { target: { value } });
}

function optionsButton(): HTMLElement {
  return screen.getByRole("button", { name: new RegExp(`^${PHONE_OPTIONS_LABEL}`) });
}

describe("the keys", () => {
  test("Enter does not send; it adds a line as in each text box", async () => {
    const { onSend } = renderComposer();
    type("@impl fix it");
    // `fireEvent` returns false when the handler prevented the default (the new line).
    const notPrevented = fireEvent.keyDown(textBox(), { key: "Enter" });
    expect(notPrevented).toBe(true);
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    // The hint says it, for a screen reader with the text box.
    expect(screen.getByText(PHONE_KEYS_TEXT).id).not.toBe("");
    expect(textBox().getAttribute("aria-describedby")).toContain(
      screen.getByText(PHONE_KEYS_TEXT).id,
    );
  });

  test("only the button sends", async () => {
    const { onSend } = renderComposer();
    type("@impl fix it");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Send" })));
    expect(onSend).toHaveBeenCalledOnce();
    expect(onSend.mock.calls[0]?.[0]).toMatchObject({ body: "@impl fix it", kind: "message" });
  });
});

describe("the sheet of the recipients, the kind and urgent", () => {
  test("the button says what it opens, and shows the kind", () => {
    renderComposer();
    expect(optionsButton().textContent).toBe(`${PHONE_OPTIONS_LABEL}Message`);
    expect(optionsButton().getAttribute("aria-haspopup")).toBe("dialog");
  });

  test("opens as a sheet; a name button adds the mention; the kind and urgent go into the draft", async () => {
    const { onSend } = renderComposer();
    // The desktop row of the kind and urgent is not on the page.
    expect(screen.queryByLabelText("Kind")).toBeNull();
    await settle(() => fireEvent.click(optionsButton()));
    const sheet = screen.getByRole("dialog", { name: "Recipients, kind and urgent" });
    expect(sheet.classList.contains(SHEET_CLASS)).toBe(true);
    // The sheet opens at its top: the title has the focus.
    expect(document.activeElement).toBe(
      within(sheet).getByRole("heading", { name: "Recipients, kind and urgent" }),
    );
    const names = within(sheet).getByRole("group", { name: "Name a recipient in the message" });
    await settle(() => fireEvent.click(within(names).getByRole("button", { name: "@impl" })));
    expect(textBox().value).toMatch(/^@impl\s*$/);
    await settle(() =>
      chooseOption(within(sheet).getByLabelText("Kind") as HTMLSelectElement, "task"),
    );
    await settle(() => fireEvent.click(within(sheet).getByLabelText("Urgent")));
    await settle(() => fireEvent.click(within(sheet).getByRole("button", { name: "Done" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    // The button shows the choice.
    expect(optionsButton().textContent).toBe(`${PHONE_OPTIONS_LABEL}Task · Urgent`);
    type(`${textBox().value}look at the parser`);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Send" })));
    expect(onSend.mock.calls[0]?.[0]).toMatchObject({ kind: "task", urgent: true });
  });
});

// Phone issue 4.1 (PR #609, points 4 and 9): after these errors the message
// can be in the room. The composer keeps no text to send again.
describe("a send that can be in the room", () => {
  const RUST = import.meta.glob(
    ["../../../mobile/src-tauri/src/lock.rs", "../../../mobile/src-tauri/src/phone.rs"],
    { query: "?raw", import: "default", eager: true },
  ) as Record<string, string>;

  test("the kinds are the ones of the phone Rust", () => {
    const sources = Object.values(RUST).join("\n");
    expect(sources).toMatch(/pub const SENT_WHILE_LOCKED: &str = "sent_while_locked";/);
    expect(sources).toMatch(/pub const STARTED_AGAIN: &str = "started_again";/);
    expect([...SENT_ANYWAY_KINDS].sort()).toEqual(["sent_while_locked", "started_again"]);
  });

  for (const kind of ["sent_while_locked", "started_again"]) {
    test(`${kind}: the text goes, the sentence is a status, and no error asks to try again`, async () => {
      const sentence = `The sentence of ${kind}.`;
      renderComposer(() => Promise.reject({ kind, message: sentence }));
      type("@impl fix it");
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Send" })));
      expect(textBox().value).toBe("");
      expect(screen.getByText(sentence).getAttribute("role")).toBe("status");
      expect(screen.queryByRole("alert")).toBeNull();
      // A new text clears the sentence.
      type("@impl next");
      expect(screen.queryByText(sentence)).toBeNull();
    });
  }

  test("another error keeps the text, so that the user can try again", async () => {
    const sentence = "The open computer changed while the phone asked you. Nothing was sent.";
    renderComposer(() => Promise.reject({ kind: "unavailable", message: sentence }));
    type("@impl fix it");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Send" })));
    expect(textBox().value).toBe("@impl fix it");
    expect(screen.getByRole("alert").textContent).toBe(sentence);
  });
});

// Issue #632, part 2: the client of the phone keeps a change over a break of
// the link and sends it again with the same request ID for up to 5 minutes
// (`OPEN_CHANGE_LIFE` in src-tauri/remote/src/client.rs). A "Send again"
// after 30 s would make a second request with a new ID: a second message.
describe("a send with no answer after the time limit", () => {
  function renderHeld(answer: () => Promise<void>) {
    const onSend = vi.fn((_draft: MessageDraft) => answer());
    const holds: string[] = [];
    const guard = {
      hold(reason: string) {
        holds.push(reason);
        return () => {
          holds.splice(holds.indexOf(reason), 1);
        };
      },
    };
    render(
      <PageGuardContext.Provider value={guard}>
        <Composer
          members={[HUMAN, IMPL, REVIEWER]}
          disabled={false}
          roomRunning={true}
          onSend={onSend}
        />
      </PageGuardContext.Provider>,
    );
    return { onSend, holds };
  }

  function sendButton(): HTMLButtonElement {
    return screen.getByRole("button", { name: /^(Send|Sending…|Send again)$/ });
  }

  test("offers no Send again: Send stays off until the answer, and the page is free", async () => {
    vi.useFakeTimers();
    const answer = deferred<void>();
    const { onSend, holds } = renderHeld(() => answer.promise);
    type("@impl go");
    await settle(() => fireEvent.click(sendButton()));
    expect(holds.length).toBe(1);
    expect(textBox().readOnly).toBe(true);
    await settle(() => vi.advanceTimersByTime(SEND_TIME_LIMIT_MS));
    // No "Send again", no time-out alert: the send still goes.
    expect(sendButton().textContent).toBe("Sending…");
    expect(sendButton().disabled).toBe(true);
    expect(screen.queryByText(SEND_TIMEOUT_TEXT)).toBeNull();
    expect(screen.getByText(PHONE_SEND_WAIT_TEXT).getAttribute("role")).toBe("status");
    // Back works again: the page holds nothing.
    expect(holds).toEqual([]);
    // The text stays editable in the long wait (before it, it is read-only).
    expect(textBox().readOnly).toBe(false);
    // A second tap sends nothing.
    await settle(() => fireEvent.click(sendButton()));
    expect(onSend).toHaveBeenCalledOnce();
    // The answer comes (the client sent it again after a reconnect).
    await settle(() => answer.resolve());
    expect(textBox().value).toBe("");
    expect(sendButton().textContent).toBe("Send");
    expect(screen.queryByText(PHONE_SEND_WAIT_TEXT)).toBeNull();
  });

  test("a text that the user changed in the long wait stays after the answer", async () => {
    vi.useFakeTimers();
    const answer = deferred<void>();
    renderHeld(() => answer.promise);
    type("@impl go");
    await settle(() => fireEvent.click(sendButton()));
    await settle(() => vi.advanceTimersByTime(SEND_TIME_LIMIT_MS));
    type("@impl the next message");
    expect(textBox().value).toBe("@impl the next message");
    await settle(() => answer.resolve());
    expect(textBox().value).toBe("@impl the next message");
    expect(sendButton().textContent).toBe("Send");
  });

  test("an answer of the client after 5 minutes ('not known') ends the wait and keeps the text", async () => {
    vi.useFakeTimers();
    const answer = deferred<void>();
    renderHeld(() => answer.promise);
    type("@impl go");
    await settle(() => fireEvent.click(sendButton()));
    await settle(() => vi.advanceTimersByTime(SEND_TIME_LIMIT_MS));
    await settle(() =>
      answer.reject({
        kind: "unavailable",
        message: "It is not known if this action was done. Look before you try again.",
      }),
    );
    expect(textBox().value).toBe("@impl go");
    expect(screen.getByRole("alert").textContent).toContain("Look before you try again.");
    expect(sendButton().textContent).toBe("Send");
    expect(screen.queryByText(PHONE_SEND_WAIT_TEXT)).toBeNull();
  });
});
