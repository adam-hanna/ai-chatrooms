// The pages of the phone keep the state that the user made (phone issue 3.2,
// review of PR #594): a page under another page stays mounted, `inert` and
// not visible. The room under the approvals page is not marked read. A page
// with a write in flight refuses to close. The real composer and the real
// view "Agents" render here; the other parts are doubles.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App, rendersRoomView } from "./App";
import type { ApprovalView } from "./bindings/ApprovalView";
import type { RoomSummary } from "./bindings/RoomSummary";
import { CoreError } from "./core/errors";
import { FakeAgentCore } from "./features/agentView/testing";
import { PAGE_BUSY_SENDING, SEND_TIME_LIMIT_MS } from "./features/composer/Composer";
import { resetSeen, seen } from "./features/room/testDoubles";
import { BackLayersContext } from "./features/roomSettings/Modal";
import { createBackStack } from "./phone/nav";
import { MARK_READ_INTERVAL_MS } from "./state/controller";
import { type CommandName, FakeCore, INFO } from "./state/fakeCore";
import { initialState } from "./state/reducer";
import { RoomInFrontContext, type TellRoomInFront } from "./state/roomInFront";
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

async function startApp(
  rooms: RoomSummary[] = [summary(), SECOND],
  tell: TellRoomInFront | null = null,
) {
  const core = new FakeCore();
  const agents = new FakeAgentCore();
  const stack = createBackStack(null);
  render(
    <BackLayersContext.Provider value={stack}>
      <RoomInFrontContext.Provider value={tell}>
        <App api={core.api} agentApi={agents.api} />
      </RoomInFrontContext.Provider>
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
  const bar = document.querySelector<HTMLElement>(".phone-approvals-bar");
  if (bar === null) throw new Error("no approvals bar");
  await settle(() => fireEvent.click(bar));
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

const RECEIPT = { seq: 3, deliveredTo: ["impl"], toHuman: false, waiting: null, noticeSeq: null };

describe("a page with a write in flight: Back never traps the user (P2-3, P2-B)", () => {
  test("a send in flight keeps the page of the room, and a refused Back says why", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    type(TEXT);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Send" })));
    await waitForCall(core, "postMessage");
    expect(screen.queryByText(PAGE_BUSY_SENDING)).toBeNull();
    await settle(() => stack.back());
    expect(stack.depth()).toBe(1);
    screen.getByRole("heading", { name: "Review loop", level: 1 });
    // The reason shows outside the pages, as a status.
    expect(screen.getByText(PAGE_BUSY_SENDING).getAttribute("role")).toBe("status");
    await settle(() =>
      fireEvent.click(pageOf("Review loop").getByRole("button", { name: "Back" })),
    );
    screen.getByRole("heading", { name: "Review loop", level: 1 });
    await settle(() => core.resolve("postMessage", RECEIPT));
    expect(screen.queryByText(PAGE_BUSY_SENDING)).toBeNull();
    await settle(() => stack.back());
    expect(stack.depth()).toBe(0);
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
  });

  test("a send with no answer frees the page after the time limit of the composer", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      type(TEXT);
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Send" })));
      await waitForCall(core, "postMessage");
      await settle(() => stack.back());
      expect(stack.depth()).toBe(1);
      await settle(() => vi.advanceTimersByTime(SEND_TIME_LIMIT_MS));
      await settle(() => stack.back());
      expect(stack.depth()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  test("Back leaves the approvals page at once; the answer goes on, and its row stays pending", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    await openApprovals(core);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Allow once" })));
    await waitForCall(core, "answerApproval");
    await settle(() => stack.back());
    expect(stack.depth()).toBe(1);
    screen.getByRole("heading", { name: "Review loop", level: 1 });
    // The tray stays mounted, not visible, while its answer is in flight.
    const hidden = screen.getByRole("heading", { name: "Approvals", level: 1, hidden: true });
    expect(slotOf(hidden).hasAttribute("inert")).toBe(true);
    // Back again: the user is not trapped on any page.
    await openApprovals(core);
    // The same row: still pending, so no second answer.
    screen.getByText("Sending the answer…");
    expect(screen.getByRole("button", { name: "Allow once" }).hasAttribute("disabled")).toBe(true);
    expect(core.calls("answerApproval")).toHaveLength(1);
    await settle(() => stack.back());
    await settle(() => core.resolve("answerApproval", undefined));
    // The answer ended: the tray goes.
    expect(screen.queryByRole("heading", { name: "Approvals", hidden: true })).toBeNull();
  });

  test("a failed answer after Back shows on the page that shows then", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    await openApprovals(core);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Allow once" })));
    await waitForCall(core, "answerApproval");
    await settle(() => stack.back());
    await failAnswer(core, [approval("a")]);
    const alert = screen.getByRole("alert");
    // The notice names the agent and the room of the request (round 3, P3-2).
    expect(alert.textContent).toContain(
      "The answer to impl in Review loop was not sent: the store is busy",
    );
    // The room page shows, with the notice above it.
    screen.getByRole("heading", { name: "Review loop", level: 1 });
    await settle(() => fireEvent.click(within(alert).getByRole("button", { name: "Open" })));
    screen.getByRole("heading", { name: "Approvals", level: 1 });
    expect(screen.queryByText(/The answer was not sent/)).toBeNull();
  });

  test("a failed answer while the approvals page shows stays on its row, with no notice", async () => {
    const { core } = await startApp();
    await openRoom();
    await openApprovals(core);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Allow once" })));
    await waitForCall(core, "answerApproval");
    await settle(() =>
      core.reject("answerApproval", new CoreError("internal", "the store is busy")),
    );
    expect(screen.queryByText(/The answer was not sent/)).toBeNull();
    expect(pageOf("Approvals").getByText(/the store is busy/)).toBeTruthy();
  });
});

describe("the notices of failed answers (round 3, P3-2)", () => {
  test("a notice for each request; a notice goes when its request leaves the list", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    const second = approval("b", { memberId: "rev", memberName: "rev", createdAt: 101 });
    await settle(() => core.emit(approvalChanged(second)));
    await openApprovals(core);
    for (const button of screen.getAllByRole("button", { name: "Allow once" })) {
      await settle(() => fireEvent.click(button));
    }
    expect(core.calls("answerApproval")).toHaveLength(2);
    await settle(() => stack.back());
    await failAnswer(core, [approval("a"), second]);
    await failAnswer(core, [approval("a"), second]);
    // Two failures: two notices, the first one is not replaced.
    const texts = screen.getAllByRole("alert").map((alert) => alert.textContent ?? "");
    expect(texts).toHaveLength(2);
    expect(texts[0]).toContain("The answer to impl in Review loop was not sent");
    expect(texts[1]).toContain("The answer to rev in Review loop was not sent");
    // The request of rev was answered at the computer: its notice goes.
    await settle(() => core.emit(approvalChanged({ ...second, state: "allowed" })));
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(screen.queryByText(/The answer to rev/)).toBeNull();
  });

  test("a request that left before the error gets no notice", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    await openApprovals(core);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Allow once" })));
    await waitForCall(core, "answerApproval");
    await settle(() => stack.back());
    await failAnswer(core, []);
    expect(screen.queryByText(/was not sent/)).toBeNull();
  });
});

describe("the focus at an open (round 3, P3-1)", () => {
  test("the approvals page that opens again while its answer runs gets the focus on its heading", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    await openApprovals(core);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Allow once" })));
    await waitForCall(core, "answerApproval");
    await settle(() => stack.back());
    const bar = element(document.querySelector(".phone-approvals-bar"));
    act(() => bar.focus());
    await settle(() => fireEvent.click(bar));
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement).toBe(
      screen.getByRole("heading", { name: "Approvals", level: 1 }),
    );
  });
});

describe("the slot of a page that scrolls as a whole on its side (round 3, P3-3)", () => {
  const roomSlots = () => document.querySelectorAll(".phone-slot.phone-slot-room");

  test("only the slot of a room with its RoomView has the class phone-slot-room", async () => {
    const { core, stack } = await startApp();
    // The list.
    expect(roomSlots()).toHaveLength(0);
    // A room that shows.
    await openRoom();
    expect(roomSlots()).toHaveLength(1);
    expect(
      slotOf(screen.getByRole("heading", { name: "Review loop", level: 1 })).classList,
    ).toContain("phone-slot-room");
    await settle(() => stack.back());
    // A room that is still read.
    await settle(() => fireEvent.click(roomList().getByRole("button", { name: /^Second room/ })));
    await waitForCall(core, "getRoom");
    expect(roomSlots()).toHaveLength(0);
    await settle(() => core.reject("getRoom", new Error("no network")));
    await settle(() => stack.back());
    // The settings.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
    screen.getByRole("heading", { name: "Settings", level: 1 });
    expect(roomSlots()).toHaveLength(0);
  });
});

describe("the focus after Back (P3-2)", () => {
  test("goes to the control that opened the page, else to the heading of the page", async () => {
    const { core, stack } = await startApp();
    const row = roomList().getByRole("button", { name: /^Review loop/ });
    act(() => row.focus());
    await openRoom();
    await settle(() => stack.back());
    expect(document.activeElement).toBe(row);
    // The approvals bar opened the page. The bar is not there while the
    // approvals show, so after Back it is a new element: the heading of the
    // list takes the focus.
    await settle(() => core.emit(approvalChanged(approval("a"))));
    const bar = element(document.querySelector(".phone-approvals-bar"));
    act(() => bar.focus());
    await settle(() => fireEvent.click(bar));
    screen.getByRole("heading", { name: "Approvals", level: 1 });
    await settle(() => stack.back());
    expect(document.activeElement).toBe(
      screen.getByRole("navigation", { name: "Rooms" }).closest(".phone-slot")?.querySelector("h1"),
    );
  });

  test("from the approvals page over a room: the room line button that opened it", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    await settle(() => core.emit(approvalChanged(approval("a"))));
    const open = within(element(document.querySelector(".room-phone-top"))).getByRole("button", {
      name: "1 approval waits (all rooms)",
    });
    act(() => open.focus());
    await settle(() => fireEvent.click(open));
    screen.getByRole("heading", { name: "Approvals", level: 1 });
    await settle(() => stack.back());
    expect(document.activeElement).toBe(open);
  });
});

describe("the timeline under another page (V5) and the count (V10)", () => {
  test("the timeline of a room under the approvals page is not active", async () => {
    const { core, stack } = await startApp();
    await openRoom();
    expect(seen.timeline?.active).toBe(true);
    await openApprovals(core);
    expect(seen.timeline?.active).toBe(false);
    await settle(() => stack.back());
    expect(seen.timeline?.active).toBe(true);
  });
});

describe("the page bar of a room page that has no RoomView (P2-2)", () => {
  test("while the room is read, and after a failed read, Back shows", async () => {
    const { core, stack } = await startApp();
    await settle(() => core.emit(approvalChanged(approval("a"))));
    await settle(() => fireEvent.click(roomList().getByRole("button", { name: /^Second room/ })));
    await waitForCall(core, "getRoom");
    screen.getByText("Reading the room…");
    // On its side the bar stays: the page has no room line with the count (P3-3).
    const shell = () => element(document.querySelector(".phone-app"));
    expect(shell().classList.contains("phone-app-room")).toBe(false);
    expect(document.querySelector(".phone-approvals-bar")).not.toBeNull();
    expect(screen.getByRole("heading", { name: "Second room", level: 1 })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Back" })).toBeTruthy();
    await settle(() => core.reject("getRoom", new Error("no network")));
    await settle();
    screen.getByText("The room could not be read.");
    expect(shell().classList.contains("phone-app-room")).toBe(false);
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

function element(value: Element | null): HTMLElement {
  if (!(value instanceof HTMLElement)) throw new Error("no element");
  return value;
}

/** Fails the oldest answer in flight. The controller reads the list again first: `open` is the list. */
async function failAnswer(core: FakeCore, open: ApprovalView[]): Promise<void> {
  core.manual("listApprovals");
  await settle(() => core.reject("answerApproval", new CoreError("internal", "the store is busy")));
  await settle(() => core.resolve("listApprovals", open));
}

describe("the room in front (phone design 6.3; review of PR #626, P2-A)", () => {
  test("the page of a room, also its view Agents, is the room in front; another page is not", async () => {
    const tell = vi.fn<TellRoomInFront>();
    const { core, stack } = await startApp(undefined, tell);
    expect(tell).toHaveBeenLastCalledWith(null, null);
    await openRoom();
    expect(tell).toHaveBeenLastCalledWith(ROOM_ID, "Review loop");
    const count = tell.mock.calls.length;
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Agents" })));
    expect(tell.mock.calls.length).toBe(count);
    // The approvals page covers the room: no room in front.
    await openApprovals(core);
    expect(tell).toHaveBeenLastCalledWith(null, null);
    await settle(() => stack.back());
    expect(tell).toHaveBeenLastCalledWith(ROOM_ID, "Review loop");
    // Back to the list: the user left the room.
    await settle(() => stack.back());
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
    expect(tell).toHaveBeenLastCalledWith(null, null);
  });
});

// Issue #632, review of PR #635, P2-2: after 30 s with no answer, Back works
// while the send goes on. The send is held above the page of the room.
describe("a send that outlives the page of its room (heldSends)", () => {
  const NOT_KNOWN = "It is not known if this action was done. Look before you try again.";

  /** Sends TEXT, waits for the time limit of the composer, and goes Back to the list. */
  async function sendAndLeave(core: FakeCore, stack: ReturnType<typeof createBackStack>) {
    await openRoom();
    type(TEXT);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Send" })));
    await waitForCall(core, "postMessage");
    await settle(() => vi.advanceTimersByTime(SEND_TIME_LIMIT_MS));
    expect(screen.queryByRole("button", { name: "Send again" })).toBeNull();
    await settle(() => stack.back());
    expect(stack.depth()).toBe(0);
    expect(screen.queryByLabelText("Message")).toBeNull();
  }

  function noticeText(): string {
    return document.querySelector(".phone-notices")?.textContent ?? "";
  }

  test("a late failure gives a notice that names the room, and the text comes back", async () => {
    const { core, stack } = await startApp();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      await sendAndLeave(core, stack);
      await settle(() => core.reject("postMessage", new CoreError("unavailable", NOT_KNOWN)));
      expect(noticeText()).toContain('The message in "Review loop" was not sent:');
      expect(noticeText()).toContain(NOT_KNOWN);
      await openRoom();
      expect(textBox().value).toBe(TEXT);
      const composer = screen.getByRole("form", { name: "Composer" });
      expect(within(composer).getByRole("alert").textContent).toContain(NOT_KNOWN);
      // The user looks first, then sends again on purpose: a new send.
      expect(screen.getByRole("button", { name: "Send" }).hasAttribute("disabled")).toBe(false);
      // Back and the room again: the text came back once only.
      await settle(() => stack.back());
      await openRoom();
      expect(textBox().value).toBe("");
    } finally {
      vi.useRealTimers();
    }
  });

  test("a late success leaves no notice and no text", async () => {
    const { core, stack } = await startApp();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      await sendAndLeave(core, stack);
      await settle(() => core.resolve("postMessage", RECEIPT));
      expect(noticeText()).not.toContain("Review loop");
      await openRoom();
      expect(textBox().value).toBe("");
      expect(
        within(screen.getByRole("form", { name: "Composer" })).queryByRole("alert"),
      ).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  test("the room again during the wait shows the send: the text, Sending… and no second send", async () => {
    const { core, stack } = await startApp();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      await sendAndLeave(core, stack);
      await openRoom();
      expect(textBox().value).toBe(TEXT);
      const button = screen.getByRole("button", { name: "Sending…" });
      expect(button.hasAttribute("disabled")).toBe(true);
      await settle(() => fireEvent.click(button));
      expect(core.calls("postMessage")).toHaveLength(1);
      // The answer comes while this composer shows: it clears the text, with no notice.
      await settle(() => core.resolve("postMessage", RECEIPT));
      expect(textBox().value).toBe("");
      expect(screen.getByRole("button", { name: "Send" })).toBeTruthy();
      expect(noticeText()).not.toContain("Review loop");
    } finally {
      vi.useRealTimers();
    }
  });

  test("another room during the wait sends as usual; the failure of the first names the first", async () => {
    const { core, stack } = await startApp();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      await sendAndLeave(core, stack);
      await settle(() => fireEvent.click(roomList().getByRole("button", { name: /^Second room/ })));
      await waitForCall(core, "getRoom");
      await settle(() => {
        core.resolve("getRoom", {
          room: SECOND,
          members: [HUMAN, member("impl", { roomId: SECOND.id })],
        });
        core.resolve("readMessages", []);
      });
      screen.getByRole("heading", { name: "Second room", level: 1 });
      expect(textBox().value).toBe("");
      type("@impl in the second room");
      expect(screen.getByRole("button", { name: "Send" }).hasAttribute("disabled")).toBe(false);
      await settle(() => core.rejectAt("postMessage", 0, new CoreError("unavailable", NOT_KNOWN)));
      expect(noticeText()).toContain('The message in "Review loop" was not sent:');
      // The second room keeps its own text.
      expect(textBox().value).toBe("@impl in the second room");
    } finally {
      vi.useRealTimers();
    }
  });

  test("a new app (as after a lock and an unlock) has no held send and no text", async () => {
    const { core, stack } = await startApp();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      await sendAndLeave(core, stack);
      // The lock unmounts the app; the unlock mounts a new one.
      cleanup();
      const again = await startApp();
      await openRoom();
      expect(textBox().value).toBe("");
      expect(screen.getByRole("button", { name: "Send" })).toBeTruthy();
      // The old send ends after the lock: nothing shows, and nothing fails.
      await settle(() =>
        core.reject("postMessage", { kind: "sent_while_locked", message: "locked" }),
      );
      expect(noticeText()).toBe("");
      expect(again.core.calls("postMessage")).toHaveLength(0);
    } finally {
      vi.useRealTimers();
    }
  });
});
