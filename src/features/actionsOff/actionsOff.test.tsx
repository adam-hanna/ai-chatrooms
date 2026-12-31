// "Each action is off" while the phone has no connection (docs/design-phone.md,
// section 12; issue #632): the shared controls with the state, and the
// desktop, which never gives it.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { ApprovalAnswer } from "../../bindings/ApprovalAnswer";
import type { CapabilityView } from "../../bindings/CapabilityView";
import type { MessageDraft } from "../../bindings/MessageDraft";
import { approval, HUMAN, member, message, ROOM_ID, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { ApprovalsTray } from "../approvals/ApprovalsTray";
import { Composer } from "../composer/Composer";
import { ContextActionsPart } from "../members/ContextControls";
import { Confirm } from "../members/MemberActions";
import { RoomSettings } from "../roomSettings/RoomSettings";
import { GateControls } from "../timeline/Controls";
import { ACTIONS_OFF_TEXT, ActionsOffContext } from "./actionsOff";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const IMPL = member("impl", { name: "impl", role: "implementer" });
const CAPABILITIES: CapabilityView = {
  compact: true,
  compactKeep: true,
  setModelLive: true,
  contextUsage: true,
  permissionRequests: true,
  listSessions: true,
  interrupt: true,
  steer: false,
};

/** The value of the context: `undefined` gives no provider (the desktop). */
type Off = boolean | undefined;

function wrap(off: Off, children: ReactNode): ReactNode {
  return off === undefined ? (
    children
  ) : (
    <ActionsOffContext.Provider value={off}>{children}</ActionsOffContext.Provider>
  );
}

function calls() {
  return {
    onSend: vi.fn((_draft: MessageDraft) => Promise.resolve()),
    onAnswer: vi.fn((_id: string, _answer: ApprovalAnswer) => Promise.resolve()),
    onStopTurn: vi.fn((_id: string) => Promise.resolve()),
    onConfirm: vi.fn(),
    onCancel: vi.fn(),
    onSave: vi.fn(() => Promise.resolve()),
    onClose: vi.fn(),
    onDecide: vi.fn(() => Promise.resolve()),
  };
}

/** Each shared control that a change starts, in one page. */
function renderAll(off: Off) {
  const spies = calls();
  const view = render(
    wrap(
      off,
      <>
        <Composer
          members={[HUMAN, IMPL]}
          disabled={false}
          roomRunning={true}
          onSend={spies.onSend}
        />
        <ApprovalsTray
          approvals={[approval("a1")]}
          rooms={{ [ROOM_ID]: summary() }}
          members={(id) => (id === "impl" ? IMPL : null)}
          onAnswer={spies.onAnswer}
        />
        <ContextActionsPart
          member={member("busy", { name: "busy", state: "running" })}
          capabilities={CAPABILITIES}
          roomClosed={false}
          onStopTurn={spies.onStopTurn}
        />
        <Confirm
          label="Remove busy"
          question="Remove busy from the room?"
          confirmLabel="Remove"
          busy={false}
          onConfirm={spies.onConfirm}
          onCancel={spies.onCancel}
        />
        <RoomSettings room={summary()} onSave={spies.onSave} onClose={spies.onClose} />
        <GateControls
          message={message(7, { from: "impl", to: ["rev"] })}
          targets={[IMPL]}
          canDeliver={true}
          onDecide={spies.onDecide}
        />
      </>,
    ),
  );
  return { spies, view };
}

function openTray(): HTMLElement {
  fireEvent.click(screen.getByRole("button", { name: /^Approvals/ }));
  return screen.getByRole("region", { name: "Approvals" });
}

function type(value: string): void {
  const box = screen.getByLabelText("Message");
  act(() => box.focus());
  fireEvent.change(box, { target: { value } });
}

/** The controls of the test, by their accessible names. */
function controls(): HTMLElement[] {
  const tray = openTray();
  return [
    screen.getByRole("button", { name: "Send" }),
    within(tray).getByRole("button", { name: "Allow once" }),
    within(tray).getByRole("button", { name: "Deny…" }),
    screen.getByRole("button", { name: "Stop the turn of busy" }),
    screen.getByRole("button", { name: "Remove" }),
    screen.getByRole("button", { name: "Save" }),
    screen.getByRole("button", { name: "Deliver message #7" }),
  ];
}

/** The control is off: `disabled`, or `aria-disabled` for one that keeps the focus. */
function isOff(element: HTMLElement): boolean {
  return (
    (element instanceof HTMLButtonElement && element.disabled) ||
    element.getAttribute("aria-disabled") === "true"
  );
}

/** The sentence that `aria-describedby` of the control names, if any. */
function reasonOf(element: HTMLElement): string | null {
  const ids = (element.getAttribute("aria-describedby") ?? "").split(" ").filter(Boolean);
  for (const id of ids) {
    const text = document.getElementById(id)?.textContent ?? "";
    if (text === ACTIONS_OFF_TEXT) return text;
  }
  return null;
}

describe("the phone with no connection", () => {
  test("each control of a change is off, and says why where it shows and to a screen reader", async () => {
    renderAll(true);
    type("@impl go");
    await settle();
    for (const control of controls()) {
      expect(isOff(control), control.textContent ?? "").toBe(true);
      expect(reasonOf(control), control.textContent ?? "").toBe(ACTIONS_OFF_TEXT);
    }
    // The sentence is visible text, not only a label.
    expect(screen.getAllByText(ACTIONS_OFF_TEXT).length).toBeGreaterThanOrEqual(6);
  });

  test("a tap, a key and a submit start no change", async () => {
    const { spies } = renderAll(true);
    type("@impl go");
    await settle();
    const tray = openTray();
    fireEvent.click(screen.getByRole("button", { name: "Stop the turn of busy" }));
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    fireEvent.submit(screen.getByRole("button", { name: "Send" }));
    fireEvent.submit(screen.getByRole("button", { name: "Save" }));
    // The key A of a request in the tray.
    const article = within(tray).getByRole("article");
    fireEvent.keyDown(article, { key: "a" });
    await settle();
    expect(spies.onStopTurn).not.toHaveBeenCalled();
    expect(spies.onConfirm).not.toHaveBeenCalled();
    expect(spies.onSend).not.toHaveBeenCalled();
    expect(spies.onSave).not.toHaveBeenCalled();
    expect(spies.onAnswer).not.toHaveBeenCalled();
  });

  test("the text of the composer stays, and Cancel, the fields and reading stay on", async () => {
    const { spies } = renderAll(true);
    type("@impl keep this");
    await settle();
    const box = screen.getByLabelText("Message");
    expect(box).toHaveProperty("value", "@impl keep this");
    expect(box).toHaveProperty("readOnly", false);
    const cancels = screen.getAllByRole("button", { name: "Cancel" });
    for (const cancel of cancels) expect(isOff(cancel)).toBe(false);
    fireEvent.click(cancels[0] as HTMLElement);
    expect(spies.onCancel.mock.calls.length + spies.onClose.mock.calls.length).toBe(1);
    // Redirect… opens its form (no change): only its submit is off.
    const redirect = screen.getByRole("button", { name: "Redirect message #7" });
    expect(isOff(redirect)).toBe(false);
  });

  test("the connection comes back: each control is on again, with no sentence", async () => {
    const { spies, view } = renderAll(true);
    type("@impl go");
    await settle();
    expect(screen.getAllByText(ACTIONS_OFF_TEXT).length).toBeGreaterThan(0);
    view.rerender(
      wrap(
        false,
        <Composer
          members={[HUMAN, IMPL]}
          disabled={false}
          roomRunning={true}
          onSend={spies.onSend}
        />,
      ),
    );
    expect(screen.queryByText(ACTIONS_OFF_TEXT)).toBeNull();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Send" })));
    expect(spies.onSend).toHaveBeenCalledOnce();
  });
});

/** The HTML with each ID of `useId` in the order of its first use: a new mount counts on. */
function plain(html: string): string {
  const seen = new Map<string, string>();
  return html.replace(/«[^»]*»|:r[0-9a-z]+:|_r_[0-9a-z]+_/g, (id) => {
    const known = seen.get(id) ?? `id${seen.size}`;
    seen.set(id, known);
    return known;
  });
}

describe("the desktop", () => {
  test("no provider and a connected phone give the same DOM, with no sentence and no extra ID", async () => {
    const desktop = renderAll(undefined);
    openTray();
    const desktopHtml = plain(desktop.view.container.innerHTML);
    cleanup();
    const connected = renderAll(false);
    openTray();
    expect(plain(connected.view.container.innerHTML)).toBe(desktopHtml);
    cleanup();
    renderAll(undefined);
    type("@impl go");
    await settle();
    expect(screen.queryByText(ACTIONS_OFF_TEXT)).toBeNull();
    for (const control of controls()) {
      expect(reasonOf(control)).toBeNull();
      expect(control.getAttribute("aria-describedby") ?? "").not.toContain("actions-off");
    }
    expect(document.querySelector(".actions-off-note")).toBeNull();
  });

  test("only the phone shell gives the state", () => {
    const files = import.meta.glob("../../**/*.tsx", {
      query: "?raw",
      import: "default",
      eager: true,
    }) as Record<string, string>;
    const providers = Object.entries(files)
      .filter(
        ([path, text]) => !path.includes(".test.") && text.includes("ActionsOffContext.Provider"),
      )
      .map(([path]) => path);
    expect(providers).toEqual(["../../phone/shell/PhoneShell.tsx"]);
  });
});
