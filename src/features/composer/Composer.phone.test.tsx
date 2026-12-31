// The composer in the phone form (docs/design-phone.md, section 14.2,
// "Composer"; phone issue 3.2): Enter makes a new line, only the button
// sends, and the recipients, the kind and "urgent" open as a sheet.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MessageDraft } from "../../bindings/MessageDraft";
import { HUMAN, member } from "../../state/testing";
import { chooseOption, failOnConsoleErrors, settle } from "../../state/testingDom";
import { SHEET_CLASS } from "../roomSettings/Modal";
import { Composer, PHONE_KEYS_TEXT, PHONE_OPTIONS_LABEL, SENT_ANYWAY_KINDS } from "./Composer";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone" } };
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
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
