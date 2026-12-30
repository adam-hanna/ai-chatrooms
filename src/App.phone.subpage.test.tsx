// The sub page of the phone shell (phone issue 3.3): a page that a part of
// another page opens (the card of an agent, a settings group). It has its own
// layer, its own slot and its own guard. Back closes it, and refuses while a
// write with a time limit runs in it. The page under it stays mounted and
// `inert`. The doubles of `subPage.testing.tsx` stand in for the settings
// page and the members panel.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import appPhoneCss from "./App.phone.css?raw";
import { FakeAgentCore } from "./features/agentView/testing";
import roomPhoneCss from "./features/room/room.phone.css?raw";
import { resetSeen } from "./features/room/testDoubles";
import { BackLayersContext } from "./features/roomSettings/Modal";
import { PAGE_WRITE_LATE_TEXT, PAGE_WRITE_LIMIT_MS } from "./features/roomSettings/pageWrite";
import { ROOM_SETTINGS_REASON } from "./features/roomSettings/RoomSettings";
import { DOUBLE_SAVE_REASON, doubleWrites } from "./features/roomSettings/subPage.testing";
import { createBackStack } from "./phone/nav";
import { type CommandName, FakeCore, INFO } from "./state/fakeCore";
import {
  approval,
  approvalChanged,
  flushPromises,
  HUMAN,
  member,
  messages,
  provider,
  ROOM_ID,
  snapshot,
  summary,
} from "./state/testing";
import { failOnConsoleErrors, settle, settledScreen } from "./state/testingDom";

vi.mock("./core/platform", async (original) => {
  const real = await original<typeof import("./core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone" } };
});
vi.mock("./features/timeline/Timeline", async () => ({
  Timeline: (await import("./features/room/testDoubles")).TimelineDouble,
}));
vi.mock("./features/members/MembersPanel", async () => ({
  MembersPanel: (await import("./features/roomSettings/subPage.testing")).MembersPanelWithCard,
}));
vi.mock("./features/settings/SettingsPage", async () => ({
  SettingsPage: (await import("./features/roomSettings/subPage.testing")).SettingsPageWithGroup,
}));

failOnConsoleErrors();

beforeEach(() => {
  resetSeen();
  doubleWrites.length = 0;
});
afterEach(async () => {
  for (const write of doubleWrites) write.resolve();
  cleanup();
  await flushPromises();
  vi.useRealTimers();
});

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

async function startApp(rooms = [summary()]) {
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

function slotOf(element: Element): HTMLElement {
  const slot = element.closest<HTMLElement>(".phone-slot");
  if (slot === null) throw new Error("not in a page");
  return slot;
}

function heading(name: string): HTMLElement {
  return screen.getByRole("heading", { name, level: 1 });
}

async function openSettingsGroup(): Promise<HTMLElement> {
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
  const opener = screen.getByRole("button", { name: "Open Double group" });
  act(() => opener.focus());
  await settle(() => fireEvent.click(opener));
  return opener;
}

async function openCard(): Promise<void> {
  await settle(() =>
    fireEvent.click(
      within(screen.getByRole("navigation", { name: "Rooms" })).getByRole("button", {
        name: /^Review loop/,
      }),
    ),
  );
  (await settledScreen()).getByRole("heading", { name: "Review loop", level: 1 });
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Members" })));
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open impl" })));
}

describe("the sub page", () => {
  test("is a page of its own: a layer, a slot that scrolls, a heading, the page under it inert", async () => {
    const { stack } = await startApp();
    await openSettingsGroup();
    expect(stack.depth()).toBe(2);
    const title = heading("Double group");
    expect(title.tabIndex).toBe(-1);
    expect(document.activeElement).toBe(title);
    const slot = slotOf(title);
    expect(slot.contains(screen.getByTestId("sub-body"))).toBe(true);
    // A page of forms scrolls as a whole in its own slot (App.phone.css).
    expect(slot.classList).toContain("phone-slot-page");
    expect(slot.hasAttribute("inert")).toBe(false);
    // The settings page under it stays mounted, `inert` and not visible.
    const under = slotOf(screen.getByRole("button", { name: "Open Double group", hidden: true }));
    expect(under.hasAttribute("inert")).toBe(true);
    expect(under.classList).toContain("phone-slot-under");
    expect(under.classList).toContain("phone-slot-page");
  });

  test("Back closes it, and the focus goes back to the control that opened it", async () => {
    const { stack } = await startApp();
    const opener = await openSettingsGroup();
    await settle(() => stack.back());
    expect(stack.depth()).toBe(1);
    expect(screen.queryByTestId("sub-body")).toBeNull();
    expect(document.activeElement).toBe(opener);
    // The Back button of its bar does the same.
    await settle(() => fireEvent.click(opener));
    await settle(() =>
      fireEvent.click(
        within(slotOf(heading("Double group"))).getByRole("button", { name: "Back" }),
      ),
    );
    expect(stack.depth()).toBe(1);
    expect(document.activeElement).toBe(opener);
  });

  test("a write keeps it at most 30 s, and a refused Back says why", async () => {
    const { stack } = await startApp();
    await openSettingsGroup();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    await settle(() => stack.back());
    expect(stack.depth()).toBe(2);
    heading("Double group");
    expect(screen.getByText(DOUBLE_SAVE_REASON).getAttribute("role")).toBe("status");
    // The Back button of the bar is refused too.
    await settle(() =>
      fireEvent.click(
        within(slotOf(heading("Double group"))).getByRole("button", { name: "Back" }),
      ),
    );
    expect(stack.depth()).toBe(2);
    await settle(() => vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS));
    expect(screen.queryByText(DOUBLE_SAVE_REASON)).toBeNull();
    expect(screen.getByText(PAGE_WRITE_LATE_TEXT)).toBeTruthy();
    // Back never traps the user.
    await settle(() => stack.back());
    expect(stack.depth()).toBe(1);
    heading("Settings");
  });

  test("a write that ends frees Back at once", async () => {
    const { stack } = await startApp();
    await openSettingsGroup();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    await settle(() => stack.back());
    expect(stack.depth()).toBe(2);
    await settle(() => doubleWrites[0]?.resolve());
    await settle(() => stack.back());
    expect(stack.depth()).toBe(1);
  });

  test("the card of an agent goes with its room", async () => {
    const { core, stack } = await startApp([summary(), summary({ id: "room-2", name: "Second" })]);
    await openCard();
    expect(stack.depth()).toBe(2);
    heading("impl");
    // The room page under the card is not the slot of a form page.
    const room = slotOf(screen.getByRole("heading", { name: "Review loop", hidden: true }));
    expect(room.hasAttribute("inert")).toBe(true);
    await settle(() => core.emit({ name: "room://deleted", payload: { roomId: ROOM_ID } }));
    await settle();
    expect(stack.depth()).toBe(0);
    expect(screen.queryByRole("heading", { name: "impl", level: 1 })).toBeNull();
    expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
  });

  test("a delete of the last room closes the card and the room page: the empty list shows", async () => {
    const { core, stack } = await startApp();
    await openCard();
    // The last room goes. The reducer turns the view to the wizard; the
    // phone shows the empty list with the notice of the delete (review of
    // PR #608, decision 2).
    await settle(() => core.emit({ name: "room://deleted", payload: { roomId: ROOM_ID } }));
    await settle();
    expect(stack.depth()).toBe(0);
    expect(screen.queryByRole("heading", { name: "impl", level: 1 })).toBeNull();
    expect(screen.queryByTestId("sub-body")).toBeNull();
    expect(screen.queryByRole("heading", { name: "New room", level: 1 })).toBeNull();
    const list = screen.getByRole("navigation", { name: "Rooms" });
    expect(list.textContent).toContain("No rooms yet.");
    expect(document.body.textContent).toContain("Review loop");
  });

  test("under the approvals page it stays mounted and inert, with its write", async () => {
    const { core, stack } = await startApp();
    await openCard();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    await settle(() => core.emit(approvalChanged(approval("a"))));
    const open = screen.getByRole("button", { name: "1 approval waits (all rooms)" });
    await settle(() => fireEvent.click(open));
    heading("Approvals");
    const card = slotOf(screen.getByTestId("sub-body"));
    expect(card.hasAttribute("inert")).toBe(true);
    // The write goes on: the Save of the card is still busy.
    expect(screen.getByRole("button", { name: "Save", hidden: true })).toHaveProperty(
      "disabled",
      true,
    );
    await settle(() => stack.back());
    heading("impl");
    expect(card.hasAttribute("inert")).toBe(false);
  });
});

describe("a write that fails after its page went (review of PR #608, decision 1)", () => {
  async function leaveAfterTheLimit(stack: ReturnType<typeof createBackStack>): Promise<void> {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    await settle(() => vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS));
    await settle(() => stack.back());
    expect(screen.queryByTestId("sub-body")).toBeNull();
  }

  test("gives one notice of the shell that names the item; OK closes it", async () => {
    const { stack } = await startApp();
    await openSettingsGroup();
    await leaveAfterTheLimit(stack);
    await settle(() => doubleWrites[0]?.reject({ kind: "io", message: "the disk is full" }));
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("The Double group was not saved: ");
    expect(alert.textContent).toContain("the disk is full");
    // No room: no Open.
    expect(within(alert).queryByRole("button", { name: "Open" })).toBeNull();
    await settle(() => fireEvent.click(within(alert).getByRole("button", { name: "OK" })));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("a new write of the item takes its notice away", async () => {
    const { stack } = await startApp();
    await openSettingsGroup();
    await leaveAfterTheLimit(stack);
    await settle(() => doubleWrites[0]?.reject({ kind: "io", message: "the disk is full" }));
    expect(screen.getByRole("alert")).toBeTruthy();
    vi.useRealTimers();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open Double group" })));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("the notice of an item of a room has Open, and goes with its room", async () => {
    const { core, stack } = await startApp([summary(), summary({ id: "room-2", name: "Second" })]);
    await openCard();
    await leaveAfterTheLimit(stack);
    await settle(() => doubleWrites[0]?.reject({ kind: "io", message: "the disk is full" }));
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("The impl was not saved: ");
    expect(within(alert).getByRole("button", { name: "Open" })).toBeTruthy();
    await settle(() => core.emit({ name: "room://deleted", payload: { roomId: ROOM_ID } }));
    await settle();
    expect(screen.queryByText(/The impl was not saved/)).toBeNull();
  });

  test("opening its room from the list keeps a failure notice; its own Open takes it away", async () => {
    const { stack } = await startApp([summary(), summary({ id: "room-2", name: "Second" })]);
    await openCard();
    await leaveAfterTheLimit(stack);
    await settle(() => doubleWrites[0]?.reject({ kind: "io", message: "the disk is full" }));
    vi.useRealTimers();
    await settle(() => stack.back());
    expect(stack.depth()).toBe(0);
    await settle(() =>
      fireEvent.click(
        within(screen.getByRole("navigation", { name: "Rooms" })).getByRole("button", {
          name: /^Review loop/,
        }),
      ),
    );
    (await settledScreen()).getByRole("heading", { name: "Review loop", level: 1 });
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("The impl was not saved: ");
    await settle(() => fireEvent.click(within(alert).getByRole("button", { name: "Open" })));
    expect(screen.queryByText(/The impl was not saved/)).toBeNull();
  });

  test("the notices are in one box with a height limit and its own scroll", async () => {
    const { stack } = await startApp();
    await openSettingsGroup();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    // The reason of a refused Back is outside the box: it always shows.
    await settle(() => stack.back());
    const reason = screen.getByText(DOUBLE_SAVE_REASON);
    expect(reason.closest(".phone-notices")).toBeNull();
    await settle(() => vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS));
    await settle(() => stack.back());
    await settle(() => doubleWrites[0]?.reject({ kind: "io", message: "the disk is full" }));
    const box = screen.getByRole("alert").closest(".phone-notices");
    expect(box).not.toBeNull();
    expect(box?.parentElement?.classList).toContain("phone-app");
    // jsdom applies no CSS: the rule of App.phone.css, for each height of the screen.
    const plain = appPhoneCss.replace(/\/\*[\s\S]*?\*\//g, "");
    const rule = /\[data-form="phone"\] \.phone-notices \{([^}]*)\}/.exec(plain);
    expect(rule).not.toBeNull();
    const body = rule?.[1] ?? "";
    expect(body).toMatch(/flex:\s*none/);
    expect(body).toMatch(/max-height:\s*40%/);
    expect(body).toMatch(/overflow-y:\s*auto/);
    // Not in a media rule: also on a phone on its side.
    const before = plain.slice(0, rule?.index ?? 0);
    const opened = (before.match(/\{/g) ?? []).length;
    const closed = (before.match(/\}/g) ?? []).length;
    expect(opened).toBe(closed);
  });

  test("a later write of the item that succeeded wins over a late failure of an older one", async () => {
    const { stack } = await startApp();
    await openCard();
    await leaveAfterTheLimit(stack);
    vi.useRealTimers();
    // The user opens the card again, and a second save succeeds.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open impl" })));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    await settle(() => doubleWrites[1]?.resolve());
    // The first save fails after that: no notice says the opposite.
    await settle(() => doubleWrites[0]?.reject({ kind: "io", message: "the disk is full" }));
    expect(screen.queryByText(/The impl was not saved/)).toBeNull();
  });

  test("an earlier write of the item that succeeded does not hide a later failure", async () => {
    const { stack } = await startApp();
    await openCard();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    await settle(() => doubleWrites[0]?.resolve());
    await leaveAfterTheLimit(stack);
    await settle(() => doubleWrites[1]?.reject({ kind: "io", message: "the disk is full" }));
    expect(screen.getByText(/The impl was not saved/)).toBeTruthy();
  });

  test("a later write of the item that succeeded takes the older failure notice away", async () => {
    const { stack } = await startApp();
    await openCard();
    await leaveAfterTheLimit(stack);
    vi.useRealTimers();
    // The user opens the card again and saves; the first save fails while the second runs.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open impl" })));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    await settle(() => stack.back());
    await settle(() => doubleWrites[0]?.reject({ kind: "io", message: "the disk is full" }));
    // The second save runs, so the card page waits; the notice of the first shows.
    expect(screen.getByText(/The impl was not saved/)).toBeTruthy();
    await settle(() => doubleWrites[1]?.resolve());
    expect(screen.queryByText(/The impl was not saved/)).toBeNull();
  });

  test("a failure while the page still shows stays in the page", async () => {
    const { stack } = await startApp();
    await openSettingsGroup();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    await settle(() => doubleWrites[0]?.reject({ kind: "io", message: "the disk is full" }));
    expect(screen.getByRole("alert").textContent).toBe("The double failed in its page.");
    expect(stack.depth()).toBe(2);
  });
});

describe("the room settings (review of PR #608, decision 3)", () => {
  async function openRoomSettings(): Promise<HTMLElement> {
    await settle(() =>
      fireEvent.click(
        within(screen.getByRole("navigation", { name: "Rooms" })).getByRole("button", {
          name: /^Review loop/,
        }),
      ),
    );
    (await settledScreen()).getByRole("heading", { name: "Review loop", level: 1 });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Menu" })));
    const opener = screen.getByRole("button", { name: "Room settings" });
    act(() => opener.focus());
    await settle(() => fireEvent.click(opener));
    return opener;
  }

  test("open as a sub page of the room, a page of forms; Back gives the focus back", async () => {
    const { stack } = await startApp();
    const opener = await openRoomSettings();
    expect(stack.depth()).toBe(2);
    const title = heading("Room settings");
    expect(document.activeElement).toBe(title);
    const slot = slotOf(title);
    expect(slot.classList).toContain("phone-slot-page");
    expect(within(slot).getByLabelText("Brief")).toBeTruthy();
    expect(within(slot).getByRole("checkbox", { name: "Full auto for every agent" })).toBeTruthy();
    // The menu of the room under it does not hold the form.
    expect(slotOf(opener).querySelector(".room-settings")).toBeNull();
    // The page scrolls as a whole: the box of the menu form has no height
    // limit in a sub page (jsdom applies no CSS; room.phone.css).
    const box = slot.querySelector(".phone-sub > .room-settings-slot");
    expect(box).not.toBeNull();
    const plain = roomPhoneCss.replace(/\/\*[\s\S]*?\*\//g, "");
    const rule =
      /\[data-form="phone"\] \.phone-sub > \.room-settings-slot \{([^}]*)\}/.exec(plain)?.[1] ?? "";
    expect(rule).toMatch(/max-height:\s*none/);
    expect(rule).toMatch(/overflow:\s*visible/);
    await settle(() => stack.back());
    expect(stack.depth()).toBe(1);
    expect(document.activeElement).toBe(opener);
  });

  test("a save holds the sub page with its reason, and closes it when it ends", async () => {
    const { core, stack } = await startApp();
    await openRoomSettings();
    const slot = slotOf(heading("Room settings"));
    fireEvent.change(within(slot).getByLabelText("Brief"), { target: { value: "A new brief." } });
    await settle(() => fireEvent.click(within(slot).getByRole("button", { name: "Save" })));
    await settle(() => stack.back());
    expect(stack.depth()).toBe(2);
    expect(screen.getByText(ROOM_SETTINGS_REASON)).toBeTruthy();
    await settle(() => core.resolve("updateRoom", summary({ brief: "A new brief." })));
    expect(stack.depth()).toBe(1);
    expect(screen.queryByRole("heading", { name: "Room settings", level: 1 })).toBeNull();
  });

  // Review of PR #608, P1-C and V14: a late save never closes the page that
  // the user opened again.
  test("a late save does not close the room settings that the user opened again", async () => {
    const { core, stack } = await startApp();
    await openRoomSettings();
    let slot = slotOf(heading("Room settings"));
    fireEvent.change(within(slot).getByLabelText("Brief"), { target: { value: "A new brief." } });
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    await settle(() => fireEvent.click(within(slot).getByRole("button", { name: "Save" })));
    await settle(() => vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS));
    await settle(() => stack.back());
    expect(stack.depth()).toBe(1);
    vi.useRealTimers();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Room settings" })));
    slot = slotOf(heading("Room settings"));
    fireEvent.change(within(slot).getByLabelText("Brief"), { target: { value: "My draft." } });
    await settle(() => core.resolve("updateRoom", summary({ brief: "A new brief." })));
    expect(stack.depth()).toBe(2);
    slot = slotOf(heading("Room settings"));
    expect((within(slot).getByLabelText("Brief") as HTMLTextAreaElement).value).toBe("My draft.");
  });
});
