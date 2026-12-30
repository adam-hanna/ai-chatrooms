// The pages of the phone keep the state that the user made (phone issue 3.2,
// review of PR #594): a page under another page stays mounted, `inert` and
// not visible. The room under the approvals page is not marked read. A page
// with a write in flight refuses to close. The real composer and the real
// view "Agents" render here; the other parts are doubles.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App, rendersRoomView } from "./App";
import type { RoomSummary } from "./bindings/RoomSummary";
import { FakeAgentCore } from "./features/agentView/testing";
import { resetSeen } from "./features/room/testDoubles";
import { BackLayersContext } from "./features/roomSettings/Modal";
import { createBackStack } from "./phone/nav";
import { MARK_READ_INTERVAL_MS } from "./state/controller";
import { type CommandName, FakeCore, INFO } from "./state/fakeCore";
import { initialState } from "./state/reducer";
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
import { chooseOption, failOnConsoleErrors, settle, settledScreen } from "./state/testingDom";

vi.mock("./core/platform", async (original) => {
  const real = await original<typeof import("./core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone" } };
});
vi.mock("./features/timeline/Timeline", async () => ({
  Timeline: (await import("./features/room/testDoubles")).TimelineDouble,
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

beforeEach(() => resetSeen());
afterEach(async () => {
  cleanup();
  await flushPromises();
  vi.restoreAllMocks();
});

const SECOND: RoomSummary = summary({ id: "room-2", name: "Second room" });
const TEXT = "@impl a long message for the agents";

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

async function startApp(rooms: RoomSummary[] = [summary(), SECOND]) {
  const core = new FakeCore();
  const agents = new FakeAgentCore();
  const stack = createBackStack(null);
  render(
    <BackLayersContext.Provider value={stack}>
      <App api={core.api} agentApi={agents.api} />
    </BackLayersContext.Provider>,
  );
  await settle(() => core.listen());
  fireEvent.pointerDown(window);
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", rooms);
  });
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", snapshot([HUMAN, member("impl"), member("rev")]));
    core.resolve("readMessages", messages(1, 2));
  });
  return { core, stack };
}

function roomList() {
  return within(screen.getByRole("navigation", { name: "Rooms", hidden: true }));
}

async function openRoom(): Promise<void> {
  await settle(() => fireEvent.click(roomList().getByRole("button", { name: /^Review loop/ })));
  (await settledScreen()).getByRole("heading", { name: "Review loop", level: 1 });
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

/** The page whose bar or header has the heading `name`. */
function pageOf(name: string) {
  return within(slotOf(screen.getByRole("heading", { name, level: 1 })));
}

/** The page slot of an element: the part of the stack that holds it. */
function slotOf(element: HTMLElement): HTMLElement {
  const slot = element.closest<HTMLElement>(".phone-slot");
  if (slot === null) throw new Error("not in a page");
  return slot;
}

async function openApprovals(core: FakeCore): Promise<void> {
  await settle(() => core.emit(approvalChanged(approval("a"))));
  await settle(() => fireEvent.click(screen.getByRole("button", { name: /^1 approval waits/ })));
  screen.getByRole("heading", { name: "Approvals", level: 1 });
}

describe("the page of a room under the approvals page (P1-1)", () => {
  test("keeps the typed text; it is inert and not marked read while the approvals show", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    const marked = () => core.answered.markRoomRead ?? [];
    expect(marked()).toEqual([[ROOM_ID, 2]]);
    type(TEXT);
    const box = textBox();
    await openApprovals(core);
    // The room page is still there, under the approvals page.
    expect(box.isConnected).toBe(true);
    const roomSlot = slotOf(box);
    expect(roomSlot.hasAttribute("inert")).toBe(true);
    expect(roomSlot.classList.contains("phone-slot-under")).toBe(true);
    // The list under both pages is inert too.
    expect(
      slotOf(screen.getByRole("navigation", { name: "Rooms", hidden: true })).hasAttribute("inert"),
    ).toBe(true);
    // A new message while the approvals show: the room is not marked read.
    await settle(() => core.emit(appended(message(3))));
    expect(marked()).toEqual([[ROOM_ID, 2]]);
    // The time of the shortest gap between two marks (MARK_READ_INTERVAL_MS) went by.
    const later = Date.now() + MARK_READ_INTERVAL_MS + 1;
    vi.spyOn(Date, "now").mockReturnValue(later);
    await settle(() => stack.back());
    expect(textBox()).toBe(box);
    expect(box.value).toBe(TEXT);
    expect(roomSlot.hasAttribute("inert")).toBe(false);
    // The chat shows again: the room is marked read.
    await settle();
    expect(marked().at(-1)).toEqual([ROOM_ID, 3]);
  });

  test("keeps the view Members", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Members" })));
    await openApprovals(core);
    await settle(() => stack.back());
    expect(screen.getByRole("button", { name: "Members" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
  });

  test("keeps the view Agents and its selected agent", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Agents" })));
    const select = screen.getByLabelText("Agent") as HTMLSelectElement;
    await settle(() => chooseOption(select, "rev"));
    expect(select.value).toBe("rev");
    await openApprovals(core);
    await settle(() => stack.back());
    expect(screen.getByRole("button", { name: "Agents" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
    expect((screen.getByLabelText("Agent") as HTMLSelectElement).value).toBe("rev");
  });

  test("an answer on the approvals page and Back give the room with its text", async () => {
    const { core } = await startApp();
    await openRoom();
    type(TEXT);
    await openApprovals(core);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Allow once" })));
    await settle(() => core.resolve("answerApproval", undefined));
    await settle(() => fireEvent.click(pageOf("Approvals").getByRole("button", { name: "Back" })));
    expect(textBox().value).toBe(TEXT);
  });

  test("a room that another screen deletes does not close the approvals page (P3-1)", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    await openApprovals(core);
    await settle(() => core.emit({ name: "room://deleted", payload: { roomId: ROOM_ID } }));
    await settle();
    expect(screen.getByRole("heading", { name: "Approvals", level: 1 })).toBeTruthy();
    expect(stack.depth()).toBe(1);
    await settle(() => stack.back());
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
  });
});

describe("a page with a write in flight (P2-3)", () => {
  test("a send in flight keeps the page of the room at the back gesture and at Back", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    type(TEXT);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Send" })));
    await waitForCall(core, "postMessage");
    await settle(() => stack.back());
    expect(stack.depth()).toBe(1);
    screen.getByRole("heading", { name: "Review loop", level: 1 });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Back" })));
    screen.getByRole("heading", { name: "Review loop", level: 1 });
    await settle(() =>
      core.resolve("postMessage", {
        seq: 3,
        deliveredTo: ["impl"],
        toHuman: false,
        waiting: null,
        noticeSeq: null,
      }),
    );
    await settle(() => stack.back());
    expect(stack.depth()).toBe(0);
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
  });

  test("an answer in flight keeps the approvals page", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    await openApprovals(core);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Allow once" })));
    await settle(() => stack.back());
    screen.getByRole("heading", { name: "Approvals", level: 1 });
    await settle(() => core.resolve("answerApproval", undefined));
    await settle(() => stack.back());
    screen.getByRole("heading", { name: "Review loop", level: 1 });
  });
});

describe("the page bar of a room page that has no RoomView (P2-2)", () => {
  test("while the room is read, and after a failed read, Back shows", async () => {
    const { core, stack } = await startApp();
    await settle(() => fireEvent.click(roomList().getByRole("button", { name: /^Second room/ })));
    await waitForCall(core, "getRoom");
    screen.getByText("Reading the room…");
    expect(screen.getByRole("heading", { name: "Second room", level: 1 })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Back" })).toBeTruthy();
    await settle(() => core.reject("getRoom", new Error("no network")));
    await settle();
    screen.getByText("The room could not be read.");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Back" })));
    expect(stack.depth()).toBe(0);
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
  });

  test("the rule: no RoomView while the core starts, the core failed, the room is read or failed", () => {
    const ready = {
      ...initialState,
      core: { state: "ready" as const, info: INFO },
      roomsLoaded: true,
      view: "room" as const,
      activeRoomId: ROOM_ID,
      rooms: { [ROOM_ID]: summary() },
    };
    const room = {
      members: {},
      messages: [],
      activity: {},
      stale: false,
      events: [],
      eventsFromStart: true,
    };
    expect(rendersRoomView({ ...ready, room })).toBe(true);
    expect(rendersRoomView({ ...ready, room, core: { state: "starting" } })).toBe(false);
    expect(rendersRoomView({ ...ready, room: null })).toBe(false);
    expect(rendersRoomView({ ...ready, room, roomsLoaded: false })).toBe(false);
    expect(rendersRoomView({ ...ready, room, view: "settings" })).toBe(false);
  });
});
