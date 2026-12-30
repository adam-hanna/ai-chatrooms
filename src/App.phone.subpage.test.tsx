// The sub page of the phone shell (phone issue 3.3): a page that a part of
// another page opens (the card of an agent, a settings group). It has its own
// layer, its own slot and its own guard. Back closes it, and refuses while a
// write with a time limit runs in it. The page under it stays mounted and
// `inert`. The doubles of `subPage.testing.tsx` stand in for the settings
// page and the members panel.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import { FakeAgentCore } from "./features/agentView/testing";
import { resetSeen } from "./features/room/testDoubles";
import { BackLayersContext } from "./features/roomSettings/Modal";
import { PAGE_WRITE_LATE_TEXT, PAGE_WRITE_LIMIT_MS } from "./features/roomSettings/pageWrite";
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

  test("the card of an agent goes when the page under it shows another view", async () => {
    const { core, stack } = await startApp();
    await openCard();
    // The last room goes: the page under the card shows the wizard.
    await settle(() => core.emit({ name: "room://deleted", payload: { roomId: ROOM_ID } }));
    await settle();
    expect(stack.depth()).toBe(1);
    expect(screen.queryByRole("heading", { name: "impl", level: 1 })).toBeNull();
    expect(screen.queryByTestId("sub-body")).toBeNull();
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
