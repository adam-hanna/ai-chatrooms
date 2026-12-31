// "Each action is off" while the phone has no connection (docs/design-phone.md,
// section 12; issue #632): the shared controls with the state, and the
// desktop, which never gives it.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { ApprovalAnswer } from "../../bindings/ApprovalAnswer";
import type { CapabilityView } from "../../bindings/CapabilityView";
import type { MessageDraft } from "../../bindings/MessageDraft";
import type { ProviderSettings } from "../../bindings/ProviderSettings";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { approval, HUMAN, member, message, provider, ROOM_ID, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { ApprovalsTray } from "../approvals/ApprovalsTray";
import { Composer } from "../composer/Composer";
import { ContextActionsPart } from "../members/ContextControls";
import { Confirm } from "../members/MemberActions";
import { MembersPanel } from "../members/MembersPanel";
import { ROOM_PROPS } from "../members/testing";
import { RoomControls } from "../room/RoomControls";
import { RoomSettings } from "../roomSettings/RoomSettings";
import { API_KEY_LABEL, ProvidersGroup } from "../settings/ProvidersGroup";
import { SaveTemplateDialog } from "../templates/SaveTemplateDialog";
import { CloseControls, GateControls } from "../timeline/Controls";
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
    // One rule (design 12): a button that only opens a form stays on; only
    // the control in the form that sends the change is off.
    const redirect = screen.getByRole("button", { name: "Redirect message #7" });
    expect(isOff(redirect)).toBe(false);
    expect(isOff(within(openTray()).getByRole("button", { name: "Deny…" }))).toBe(false);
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
    for (const name of ["ActionsOffContext.Provider", "LinkDownContext.Provider"]) {
      const providers = Object.entries(files)
        .filter(([path, text]) => !path.includes(".test.") && text.includes(name))
        .map(([path]) => path);
      expect(providers).toEqual(["../../phone/shell/PhoneShell.tsx"]);
    }
  });
});

// Review of PR #635, P2-1: the controls that the first round missed.
describe("the phone with no connection: more controls", () => {
  const off = (children: ReactNode) => (
    <ActionsOffContext.Provider value={true}>{children}</ActionsOffContext.Provider>
  );

  function expectOff(control: HTMLElement): void {
    expect(isOff(control), control.textContent ?? "").toBe(true);
    expect(reasonOf(control), control.textContent ?? "").toBe(ACTIONS_OFF_TEXT);
  }

  test("the room controls: Pause, Resume, Reopen and Close the room", async () => {
    const onAction = vi.fn(() => Promise.resolve());
    const room = (state: RoomSummary["state"]) => (
      <RoomControls
        room={summary({ state })}
        settingsOpen={false}
        onAction={onAction}
        onToggleSettings={vi.fn()}
      />
    );
    const view = render(off(room("running")));
    expectOff(screen.getByRole("button", { name: "Pause" }));
    fireEvent.click(screen.getByRole("button", { name: "Pause" }));
    // Close only opens the question: it stays on.
    const close = screen.getByRole("button", { name: "Close" });
    expect(isOff(close)).toBe(false);
    await settle(() => fireEvent.click(close));
    const answer = screen.getByRole("button", { name: "Close the room" });
    expectOff(answer);
    await settle(() => fireEvent.click(answer));
    expect(isOff(screen.getByRole("button", { name: "Cancel" }))).toBe(false);
    view.rerender(off(room("paused")));
    expectOff(screen.getByRole("button", { name: "Resume" }));
    fireEvent.click(screen.getByRole("button", { name: "Resume" }));
    view.rerender(off(room("closed")));
    expectOff(screen.getByRole("button", { name: "Reopen" }));
    fireEvent.click(screen.getByRole("button", { name: "Reopen" }));
    await settle();
    expect(onAction).not.toHaveBeenCalled();
  });

  test("a close proposal: Accept and Keep open", async () => {
    const onAnswerClose = vi.fn(() => Promise.resolve());
    render(off(<CloseControls onAnswerClose={onAnswerClose} />));
    for (const name of ["Accept", "Keep open"]) {
      const button = screen.getByRole("button", { name });
      expectOff(button);
      fireEvent.click(button);
    }
    await settle();
    expect(onAnswerClose).not.toHaveBeenCalled();
  });

  test("Retry of an agent with an error", async () => {
    const onRetry = vi.fn(() => Promise.resolve());
    render(
      off(
        <MembersPanel
          {...ROOM_PROPS}
          members={[
            HUMAN,
            member("impl", { state: "error", error: { kind: "other", message: "m" } }),
          ]}
          providers={[provider("provider-a")]}
          activity={{}}
          onRetry={onRetry}
        />,
      ),
    );
    const retry = screen.getByRole("button", { name: "Retry impl" });
    expectOff(retry);
    await settle(() => fireEvent.click(retry));
    expect(onRetry).not.toHaveBeenCalled();
  });

  test("Retry of an agent on a rate-limited hold", async () => {
    const onRetry = vi.fn(() => Promise.resolve());
    render(
      off(
        <MembersPanel
          {...ROOM_PROPS}
          members={[
            HUMAN,
            member("impl", { state: "held", hold: { reason: "rate_limited", until: null } }),
          ]}
          providers={[provider("provider-a")]}
          activity={{}}
          onRetry={onRetry}
        />,
      ),
    );
    const retry = screen.getByRole("button", { name: "Retry impl" });
    expectOff(retry);
    await settle(() => fireEvent.click(retry));
    expect(onRetry).not.toHaveBeenCalled();
  });

  test("Replace of a template with the same name", async () => {
    const onSave = vi.fn(() => Promise.resolve());
    const dialog = (
      <SaveTemplateDialog
        initialName="Pair"
        existingNames={["Pair"]}
        onSave={onSave}
        onClose={vi.fn()}
      />
    );
    const view = render(
      <ActionsOffContext.Provider value={false}>{dialog}</ActionsOffContext.Provider>,
    );
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    // The link breaks while the question shows.
    view.rerender(off(dialog));
    const replace = screen.getByRole("button", { name: "Replace" });
    expectOff(replace);
    await settle(() => fireEvent.click(replace));
    expect(onSave).not.toHaveBeenCalled();
  });

  test("Use my API key: the switch and its confirm", async () => {
    const onSet = vi.fn(() => Promise.resolve());
    const settings: ProviderSettings = { apiKeyFallback: {} };
    const group = (
      <ProvidersGroup
        statuses={[provider("a", { displayName: "Alpha CLI" })]}
        settings={settings}
        change={{ running: null, results: {} }}
        settingsReadFailed={false}
        onCheckAgain={() => Promise.resolve()}
        onChooseCli={() => Promise.resolve()}
        onClearCli={() => Promise.resolve()}
        onSetApiKeyFallback={onSet}
        onDismissResult={vi.fn()}
      />
    );
    const view = render(
      <ActionsOffContext.Provider value={false}>{group}</ActionsOffContext.Provider>,
    );
    // The confirm opens while the link is up, then the link breaks.
    await settle(() => fireEvent.click(screen.getByRole("checkbox", { name: API_KEY_LABEL })));
    view.rerender(off(group));
    expectOff(screen.getByRole("checkbox", { name: API_KEY_LABEL }));
    const confirm = screen.getByRole("button", { name: "Use my API key" });
    expectOff(confirm);
    await settle(() => fireEvent.click(confirm));
    expect(onSet).not.toHaveBeenCalled();
    expect(isOff(screen.getByRole("button", { name: "Cancel" }))).toBe(false);
  });
});
