// The Urgent toggle of the composer (docs/design-m4.md, sections 7.1, 7.4
// and 14.3).

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MessageDraft } from "../../bindings/MessageDraft";
import { CoreError } from "../../core/errors";
import { HUMAN, member } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { Composer, URGENT_HELP, urgentBlockText } from "./Composer";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const IMPL = member("m-impl", { name: "impl" });
const LEAD = member("m-lead", { name: "lead", isModerator: true });

function renderComposer(
  options: {
    roomRunning?: boolean;
    disabled?: boolean;
    withModerator?: boolean;
    onSend?: (draft: MessageDraft) => Promise<void>;
  } = {},
) {
  const onSend = vi.fn(options.onSend ?? (() => Promise.resolve()));
  const members = options.withModerator === true ? [HUMAN, IMPL, LEAD] : [HUMAN, IMPL];
  const element = (roomRunning: boolean) => (
    <Composer
      members={members}
      disabled={options.disabled ?? false}
      roomRunning={roomRunning}
      onSend={onSend}
    />
  );
  const view = render(element(options.roomRunning ?? true));
  return { onSend, setRunning: (running: boolean) => view.rerender(element(running)) };
}

function toggle(): HTMLInputElement {
  return screen.getByRole("checkbox", { name: "Urgent" }) as HTMLInputElement;
}

async function type(value: string): Promise<void> {
  const box = screen.getByLabelText("Message");
  act(() => box.focus());
  fireEvent.change(box, { target: { value } });
  await settle();
}

function help(): string {
  const id = toggle().getAttribute("aria-describedby") ?? "";
  return document.getElementById(id)?.textContent ?? "";
}

async function send(): Promise<void> {
  await settle(() => fireEvent.click(screen.getByRole("button", { name: /^Send/ })));
}

describe("the Urgent toggle", () => {
  test("with a recipient in a running room it is enabled, and its help names Stop turn", async () => {
    renderComposer();
    await type("@impl stop and look at the logs");
    expect(toggle().disabled).toBe(false);
    expect(toggle().checked).toBe(false);
    expect(help()).toBe(URGENT_HELP);
    expect(URGENT_HELP).toContain("Stop turn");
  });

  test("a send with the toggle on carries `urgent`, and the toggle turns off after the send", async () => {
    const { onSend } = renderComposer();
    await type("@impl stop");
    fireEvent.click(toggle());
    expect(toggle().checked).toBe(true);
    await send();
    expect(onSend).toHaveBeenCalledWith({
      to: ["impl"],
      body: "@impl stop",
      kind: "message",
      replyTo: null,
      urgent: true,
    });
    // The next draft with a recipient starts with the toggle off: the user
    // must turn it on again for each urgent message.
    await type("@impl next step");
    expect(toggle().disabled).toBe(false);
    expect(toggle().checked).toBe(false);
    await send();
    expect(onSend).toHaveBeenCalledTimes(2);
    expect(onSend.mock.calls[1]?.[0]).toMatchObject({ body: "@impl next step", urgent: false });
  });

  test("a new composer (another room: RoomView has a key for each room) starts with the toggle off", async () => {
    const onSend = vi.fn((_draft: MessageDraft) => Promise.resolve());
    const element = (room: string) => (
      <Composer key={room} members={[HUMAN, IMPL]} disabled={false} roomRunning onSend={onSend} />
    );
    const view = render(element("room-1"));
    await type("@impl stop");
    fireEvent.click(toggle());
    expect(toggle().checked).toBe(true);
    view.rerender(element("room-2"));
    await type("@impl stop");
    expect(toggle().checked).toBe(false);
    await send();
    expect(onSend.mock.calls[0]?.[0]).toMatchObject({ urgent: false });
  });

  test("a send with the toggle off carries `urgent: false`", async () => {
    const { onSend } = renderComposer();
    await type("@all look");
    await send();
    expect(onSend.mock.calls[0]?.[0]).toMatchObject({ to: ["all"], urgent: false });
  });

  test("with no recipient it is disabled, also with a moderator to route the message", async () => {
    renderComposer({ withModerator: true });
    await type("someone look at this");
    expect(toggle().disabled).toBe(true);
    expect(help()).toBe(urgentBlockText(true, false, true));
    expect(help()).toContain("needs a recipient");
  });

  test("an FYI cannot be urgent: the toggle turns off, and the send does not carry it", async () => {
    const { onSend } = renderComposer();
    await type("@impl for your information");
    fireEvent.click(toggle());
    fireEvent.change(screen.getByLabelText("Kind"), { target: { value: "fyi" } });
    expect(toggle().disabled).toBe(true);
    expect(toggle().checked).toBe(false);
    expect(help()).toContain("An FYI cannot be urgent");
    await send();
    expect(onSend.mock.calls[0]?.[0]).toMatchObject({ kind: "fyi", urgent: false });
  });

  test("a paused or closed room disables it", async () => {
    const { setRunning } = renderComposer();
    await type("@impl stop");
    fireEvent.click(toggle());
    setRunning(false);
    expect(toggle().disabled).toBe(true);
    expect(toggle().checked).toBe(false);
    expect(help()).toContain("needs a running room");
    // Back to running: the choice of the user comes back.
    setRunning(true);
    expect(toggle().checked).toBe(true);
  });

  test("a closed room (the composer is disabled) disables it", async () => {
    renderComposer({ roomRunning: false, disabled: true });
    await type("@impl stop");
    expect(toggle().disabled).toBe(true);
  });

  test("a refusal of the hub shows its text, and the text and the toggle stay", async () => {
    const refusal = "an urgent message needs a running room; resume the room first";
    renderComposer({
      onSend: () => Promise.reject(new CoreError("invalid", refusal)),
    });
    await type("@impl stop");
    fireEvent.click(toggle());
    await send();
    expect(screen.getByRole("alert").textContent).toContain(refusal);
    expect((screen.getByLabelText("Message") as HTMLTextAreaElement).value).toBe("@impl stop");
    expect(toggle().checked).toBe(true);
  });

  test("the toggle has a label and works with the keyboard", async () => {
    renderComposer();
    await type("@impl stop");
    const box = toggle();
    expect(box.labels?.[0]?.textContent).toBe("Urgent");
    act(() => box.focus());
    expect(document.activeElement).toBe(box);
  });
});
