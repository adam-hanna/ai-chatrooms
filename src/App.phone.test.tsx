// The shell of the phone form (docs/design-phone.md, sections 14.1 and 14.2;
// phone issue 3.2): one page at a time over the list of rooms, a back stack,
// and the approvals of all rooms as a bar at the top.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { type JSX, type ReactNode, useRef, useState } from "react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import type { RoomSummary } from "./bindings/RoomSummary";
import { resetSeen } from "./features/room/testDoubles";
import { BackLayersContext, Modal, SHEET_CLASS, useBackLayer } from "./features/roomSettings/Modal";
import { ROOM_DELETED } from "./features/roomSettings/RoomDeletedNotice";
import { createBackStack } from "./phone/nav";
import { type CommandName, FakeCore, INFO } from "./state/fakeCore";
import {
  appended,
  approval,
  approvalChanged,
  flushPromises,
  HUMAN,
  member,
  message,
  messages,
  provider,
  ROOM_ID,
  snapshot,
  summary,
} from "./state/testing";
import { failOnConsoleErrors, settle, settled, settledScreen } from "./state/testingDom";

vi.mock("./core/platform", async (original) => {
  const real = await original<typeof import("./core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone" } };
});

// The parts of other issues are doubles, as in `App.test.tsx`.
vi.mock("./features/timeline/Timeline", async () => ({
  Timeline: (await import("./features/room/testDoubles")).TimelineDouble,
}));
vi.mock("./features/composer/Composer", async () => ({
  Composer: (await import("./features/room/testDoubles")).ComposerDouble,
}));
vi.mock("./features/members/MembersPanel", async () => ({
  MembersPanel: (await import("./features/room/testDoubles")).MembersPanelDouble,
}));
vi.mock("./features/roomSettings/RoomSettings", async () => ({
  RoomSettings: (await import("./features/room/testDoubles")).RoomSettingsDouble,
}));
vi.mock("./features/wizard/Wizard", async () => ({
  Wizard: (await import("./features/room/testDoubles")).WizardDouble,
}));
vi.mock("./features/settings/SettingsPage", async () => ({
  SettingsPage: (await import("./features/room/testDoubles")).SettingsPageDouble,
}));

failOnConsoleErrors();

beforeEach(() => {
  resetSeen();
});

afterEach(async () => {
  cleanup();
  await flushPromises();
});

const SECOND: RoomSummary = summary({
  id: "room-2",
  name: "Second room",
  fullAuto: true,
  needsApproval: 2,
});

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

/** Starts the app in the phone form, with a back stack that has no history. */
async function startApp(rooms = [summary(), SECOND]) {
  const core = new FakeCore();
  const stack = createBackStack(null);
  render(
    <BackLayersContext.Provider value={stack}>
      <App api={core.api} />
    </BackLayersContext.Provider>,
  );
  await settle(() => core.listen());
  // A person is at the window (phone issue 1.3).
  fireEvent.pointerDown(window);
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", rooms);
  });
  // The controller reads the first room at the start, as on the desktop.
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", snapshot([HUMAN, member("impl")]));
    core.resolve("readMessages", messages(1, 2));
  });
  return { core, stack };
}

function roomList() {
  return within(screen.getByRole("navigation", { name: "Rooms" }));
}

async function openFirstRoom(): Promise<void> {
  await settle(() => fireEvent.click(roomList().getByRole("button", { name: /^Review loop/ })));
  (await settledScreen()).getByRole("heading", { name: "Review loop", level: 1 });
}

describe("the list of rooms (design 14.2, Sidebar)", () => {
  test("is the first page, with Settings, New room and Templates, and the room shows only after a tap", async () => {
    const { core, stack } = await startApp();
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Settings" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "New room" })).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "Review loop" })).toBeNull();
    // No row is the current room: the list is a page of its own.
    expect(
      roomList()
        .getByRole("button", { name: /^Review loop/ })
        .getAttribute("aria-current"),
    ).toBeNull();
    // The list does not show the chat, so no room is marked read.
    expect(core.answered.markRoomRead ?? []).toEqual([]);
    expect(stack.depth()).toBe(0);
  });

  test("Full auto and the agents that need approval show in words in the row (design 16.3)", async () => {
    await startApp();
    const row = roomList().getByRole("button", { name: /^Second room/ });
    expect(row.textContent).toContain("Full auto");
    // A phone has no hover: the count has its words on the screen.
    expect(within(row).getByTestId("needs-approval").textContent).toBe(", 2 agents need approval");
  });
});

describe("the page of a room (design 14.2, Room)", () => {
  test("opens over the list with Back, marks the room read, and Back gives the list again", async () => {
    const { core, stack } = await startApp();
    await openFirstRoom();
    expect(stack.depth()).toBe(1);
    await settled(() => expect(core.answered.markRoomRead).toEqual([[ROOM_ID, 2]]));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Back" })));
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "Review loop", level: 1 })).toBeNull();
    expect(stack.depth()).toBe(0);
    // The chat does not show: a new message is not marked read.
    await settle(() => core.emit(appended(message(3))));
    expect(core.answered.markRoomRead).toEqual([[ROOM_ID, 2]]);
  });

  test("the back gesture closes the page of the room", async () => {
    const { stack } = await startApp();
    await openFirstRoom();
    await settle(() => stack.back());
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
    expect(stack.depth()).toBe(0);
  });

  test("a room that another screen deletes gives the list and the notice", async () => {
    const { core } = await startApp();
    await openFirstRoom();
    await settle(() => core.emit({ name: "room://deleted", payload: { roomId: ROOM_ID } }));
    await settle();
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
    expect(screen.getByRole("status").textContent).toContain(ROOM_DELETED);
  });

  test("Settings opens as a page with Back", async () => {
    const { stack } = await startApp();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
    expect(screen.getByRole("heading", { name: "Settings", level: 1 })).toBeTruthy();
    expect(stack.depth()).toBe(1);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Back" })));
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
  });
});

describe("the approvals (design 14.2, Approvals tray)", () => {
  test("a bar at the top gives the count and opens the approvals as a page", async () => {
    const { core, stack } = await startApp();
    expect(screen.queryByRole("button", { name: /approvals? wait/ })).toBeNull();
    await settle(() => core.emit(approvalChanged(approval("a"))));
    expect(approvalsBar().textContent).toBe("1 approval waits (all rooms) · Open");
    await settle(() => core.emit(approvalChanged(approval("b", { createdAt: 101 }))));
    const bar = approvalsBar();
    expect(bar.textContent).toBe("2 approvals wait (all rooms) · Open");
    // The bar stays on the page of a room (the CSS hides it on its side).
    await openFirstRoom();
    expect(approvalsBar()).toBe(bar);
    // The line of the room (on its side) has the same words and the whole count.
    const line = within(element(document.querySelector(".room-phone-top")));
    line.getByRole("button", { name: "2 approvals wait (all rooms)" });
    await settle(() => fireEvent.click(bar));
    expect(bar.isConnected).toBe(false);
    expect(screen.getByRole("heading", { name: "Approvals", level: 1 })).toBeTruthy();
    // The page is open with no toggle: each request shows.
    expect(screen.getAllByRole("article")).toHaveLength(2);
    expect(screen.queryByRole("button", { name: /^Approvals/ })).toBeNull();
    expect(stack.depth()).toBe(2);
    // Back gives the page of the room again.
    await settle(() => stack.back());
    expect(screen.getByRole("heading", { name: "Review loop", level: 1 })).toBeTruthy();
  });
});

/** A dialog of the test: Escape and the back gesture close it, unless `busy`. */
function Dialog(props: { busy: boolean }): JSX.Element {
  const [open, setOpen] = useState(true);
  const button = useRef<HTMLButtonElement>(null);
  return (
    <>
      <button ref={button} type="button" onClick={() => setOpen(true)}>
        Open
      </button>
      {open && (
        <Modal
          titleId="t"
          initialFocus={button}
          returnFocus={[button]}
          busy={props.busy}
          onClose={() => setOpen(false)}
        >
          <h2 id="t">A question</h2>
        </Modal>
      )}
    </>
  );
}

describe("dialogs (design 14.2, Dialogs)", () => {
  test("a dialog is a sheet from the bottom, and the back gesture closes it", async () => {
    const stack = createBackStack(null);
    render(
      <BackLayersContext.Provider value={stack}>
        <Dialog busy={false} />
      </BackLayersContext.Provider>,
    );
    const dialog = screen.getByRole("dialog", { name: "A question" });
    expect(dialog.classList.contains("room-actions-dialog")).toBe(true);
    expect(dialog.classList.contains(SHEET_CLASS)).toBe(true);
    expect(stack.depth()).toBe(1);
    await settle(() => stack.back());
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(stack.depth()).toBe(0);
  });

  test("the back gesture does not close a busy dialog, as Escape does not", async () => {
    const stack = createBackStack(null);
    render(
      <BackLayersContext.Provider value={stack}>
        <Dialog busy={true} />
      </BackLayersContext.Provider>,
    );
    await settle(() => stack.back());
    expect(screen.getByRole("dialog", { name: "A question" })).toBeTruthy();
    expect(stack.depth()).toBe(1);
  });
});

/** A layer of the test that writes its name when the stack closes it. */
function Layer(props: { name: string; order: string[]; children?: ReactNode }): JSX.Element {
  useBackLayer(true, () => {
    props.order.push(props.name);
    return true;
  });
  return <>{props.children}</>;
}

describe("the rules of a layer (useBackLayer, design 14.1)", () => {
  test("the layer of a page before its content: a dialog that mounts with the page is on top", () => {
    const stack = createBackStack(null);
    const order: string[] = [];
    render(
      <BackLayersContext.Provider value={stack}>
        <Layer name="page" order={order} />
        <div>
          <Layer name="dialog" order={order} />
        </div>
      </BackLayersContext.Provider>,
    );
    stack.back();
    expect(order).toEqual(["dialog"]);
  });

  test("the layer of a page as a parent of its content is under the dialog: the rule forbids it", () => {
    const stack = createBackStack(null);
    const order: string[] = [];
    render(
      <BackLayersContext.Provider value={stack}>
        <Layer name="page" order={order}>
          <Layer name="dialog" order={order} />
        </Layer>
      </BackLayersContext.Provider>,
    );
    stack.back();
    // React ran the effect of the dialog first: the page is on top.
    expect(order).toEqual(["page"]);
  });

  test("a close that gives true removes the layer: the component must really close", () => {
    const stack = createBackStack(null);
    const order: string[] = [];
    render(
      <BackLayersContext.Provider value={stack}>
        <Layer name="stays" order={order} />
      </BackLayersContext.Provider>,
    );
    stack.back();
    // The component still renders, with no layer: the rule of `onClose`.
    expect(order).toEqual(["stays"]);
    expect(stack.depth()).toBe(0);
  });
});

/** The bar with the count of the approvals of all rooms. */
function approvalsBar(): HTMLElement {
  return element(document.querySelector(".phone-approvals-bar"));
}

function element(value: Element | null): HTMLElement {
  if (!(value instanceof HTMLElement)) throw new Error("no element");
  return value;
}
