// The page of a room in the phone form (docs/design-phone.md, sections 14.1,
// 14.2 "Room" and "Switch Chat, Agents", and 16.3; phone issue 3.2).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { CoreError } from "../../core/errors";
import type { RoomCache } from "../../state/reducer";
import { HUMAN, member, messages, provider, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { FULL_AUTO_WARNING, ROOM_FULL_AUTO_WARNING } from "../members/PresetWarningBadge";
import { NOT_TRUSTED_EXPLAINED, NOT_TRUSTED_INDICATOR } from "../trust/RepoTrust";
import { RoomView, type RoomViewProps } from "./RoomView";
import { fakeRoomCalls, resetSeen, seen } from "./testDoubles";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone" } };
});
vi.mock("../timeline/Timeline", async () => ({
  Timeline: (await import("./testDoubles")).TimelineDouble,
}));
vi.mock("../composer/Composer", async () => ({
  Composer: (await import("./testDoubles")).ComposerDouble,
}));
vi.mock("../members/MembersPanel", async () => ({
  MembersPanel: (await import("./testDoubles")).MembersPanelDouble,
}));
vi.mock("../roomSettings/RoomSettings", async () => ({
  RoomSettings: (await import("./testDoubles")).RoomSettingsDouble,
}));

beforeEach(() => {
  resetSeen();
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function cache(impl: Partial<Parameters<typeof member>[1]> = {}): RoomCache {
  return {
    members: {
      human: HUMAN,
      impl: member("impl", { permissionPreset: "ask", ...impl }),
      mod: member("mod", { permissionPreset: "ask", isModerator: true, role: "moderator" }),
    },
    messages: messages(1, 1),
    activity: {},
    stale: false,
    events: [],
    eventsFromStart: true,
  };
}

function renderRoom(
  room: Partial<RoomSummary> = {},
  change: Partial<RoomViewProps> = {},
  roomCache: RoomCache = cache(),
  back = true,
) {
  const props: RoomViewProps = {
    summary: summary({ hasModerator: true, ...room }),
    room: roomCache,
    providers: [provider("a")],
    messagesError: null,
    providersError: null,
    roomError: null,
    onLoadOlder: vi.fn(() => Promise.resolve()),
    onSend: vi.fn(() => Promise.resolve({ seq: 2, deliveredTo: [], toHuman: false })),
    onRetry: vi.fn(() => Promise.resolve()),
    onReload: vi.fn(() => Promise.resolve()),
    calls: fakeRoomCalls(),
    ...(back ? { onBack: vi.fn() } : {}),
    ...change,
  };
  render(<RoomView {...props} />);
  return props;
}

// jsdom drops the space at the start of a text in a span from the name.
const FULL_AUTO_SIGN = /^Full auto\s*for every agent$/;

function element(value: Element | null): HTMLElement {
  if (!(value instanceof HTMLElement)) throw new Error("no element");
  return value;
}

/** The element that a button opens (`aria-controls`). */
function controlled(button: HTMLElement): HTMLElement {
  return element(document.getElementById(button.getAttribute("aria-controls") ?? ""));
}

function header(): HTMLElement {
  const found = screen.getByRole("heading", { name: "Review loop", level: 1 }).closest("header");
  if (found === null) throw new Error("no header");
  return found;
}

describe("the header (design 14.2, Room)", () => {
  test("has Back, the name and the state; the room actions are in a menu", async () => {
    const props = renderRoom();
    const head = within(header());
    head.getByText("Running");
    const menuButton = head.getByRole("button", { name: "Menu" });
    const menu = controlled(menuButton);
    expect(menu.hidden).toBe(true);
    expect(menuButton.getAttribute("aria-expanded")).toBe("false");
    await settle(() => fireEvent.click(menuButton));
    expect(menu.hidden).toBe(false);
    expect(menuButton.getAttribute("aria-expanded")).toBe("true");
    // The actions of the room are in the menu, not in the header row.
    within(menu).getByRole("button", { name: "Pause" });
    await settle(() => fireEvent.click(head.getByRole("button", { name: "Back" })));
    expect(props.onBack).toHaveBeenCalledOnce();
  });

  test("with no onBack (the desktop shell never gives one) there is no Back", () => {
    renderRoom({}, {}, cache(), false);
    expect(within(header()).queryByRole("button", { name: "Back" })).toBeNull();
  });

  test("a safety badge opens its whole text at a tap (the tap form of the hover text)", async () => {
    renderRoom({}, {}, cache({ permissionPreset: "full_auto" }));
    const badge = within(header()).getByRole("button", { expanded: false, name: /Full auto/ });
    const text = screen.getByText(FULL_AUTO_WARNING);
    expect(text.hidden).toBe(true);
    await settle(() => fireEvent.click(badge));
    expect(text.hidden).toBe(false);
    expect(badge.getAttribute("aria-expanded")).toBe("true");
  });

  test("not trusted is a tap that opens its text", async () => {
    const calls = fakeRoomCalls({
      getRepoTrust: vi.fn((path: string) =>
        Promise.resolve({ path, root: null, trusted: false, settings: [], instructions: [] }),
      ),
    });
    await settle(() => renderRoom({}, { calls }));
    const hint = within(header()).getByRole("button", { name: NOT_TRUSTED_INDICATOR });
    const text = screen.getByText(NOT_TRUSTED_EXPLAINED);
    expect(text.hidden).toBe(true);
    await settle(() => fireEvent.click(hint));
    expect(text.hidden).toBe(false);
  });
});

describe("Full auto in the header (design 16.3)", () => {
  test("shows in words; a tap gives the text, the agents and Turn off", async () => {
    const setRoomFullAuto = vi.fn(() => Promise.resolve());
    renderRoom(
      { fullAuto: true },
      { calls: fakeRoomCalls({ setRoomFullAuto }) },
      cache({ permissionPreset: "full_auto" }),
    );
    const sign = within(header()).getByRole("button", { name: FULL_AUTO_SIGN });
    const text = screen.getByText(ROOM_FULL_AUTO_WARNING);
    expect(text.closest("div")?.hidden).toBe(true);
    await settle(() => fireEvent.click(sign));
    expect(text.closest("div")?.hidden).toBe(false);
    screen.getByText("Agents on Full auto: impl.");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Turn off" })));
    expect(setRoomFullAuto).toHaveBeenCalledWith(false, true);
  });

  test("a failed Turn off shows its error", async () => {
    const setRoomFullAuto = vi.fn(() =>
      Promise.reject(new CoreError("conflict", "The room changed.")),
    );
    renderRoom({ fullAuto: true }, { calls: fakeRoomCalls({ setRoomFullAuto }) });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: FULL_AUTO_SIGN })));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Turn off" })));
    expect(screen.getByRole("alert").textContent).toMatch(/^Full auto did not turn off: /);
  });
});

describe("the line that stays in view on a phone on its side (P2-1)", () => {
  test("has Back, the name, Full auto and the count of the open requests", async () => {
    const onOpen = vi.fn();
    renderRoom({ fullAuto: true }, { requests: { count: 2, onOpen } });
    const top = element(header().querySelector(".room-phone-top"));
    const line = within(top);
    line.getByRole("button", { name: "Back" });
    line.getByRole("heading", { name: "Review loop", level: 1 });
    // A plain text, not a control and not the look of a button (P3-4): its tap form is in the facts.
    const sign = top.querySelector(".room-phone-side-full-auto");
    expect(sign?.textContent).toBe("Full auto");
    expect(sign?.tagName).toBe("SPAN");
    expect(sign?.classList.contains("badge")).toBe(false);
    // The words of the bar: the count is of all rooms (P3-5).
    await settle(() =>
      fireEvent.click(line.getByRole("button", { name: "2 approvals wait (all rooms)" })),
    );
    expect(onOpen).toHaveBeenCalledOnce();
    // The facts, with the tap form of Full auto, are not in this line.
    expect(top.contains(screen.getByRole("button", { name: FULL_AUTO_SIGN }))).toBe(false);
  });

  test("has no count with no open request, and no Full auto when the switch is off", () => {
    renderRoom({}, { requests: { count: 0, onOpen: vi.fn() } });
    const top = element(header().querySelector(".room-phone-top"));
    expect(top.querySelector(".room-phone-side-sign")).toBeNull();
  });
});

describe("the page under another page (P1-1)", () => {
  test("shown false: the chat does not show, so the room is not marked read; true again marks it", async () => {
    const onChatShown = vi.fn();
    const props = renderRoom({}, { onChatShown, shown: false });
    expect(onChatShown).toHaveBeenLastCalledWith(props.summary.id, false);
    cleanup();
    renderRoom({}, { onChatShown, shown: true });
    expect(onChatShown).toHaveBeenLastCalledWith(props.summary.id, true);
  });
});

describe("the switch Chat, Agents, Members (design 14.2)", () => {
  test("has three buttons under the header, and Members shows the members panel", async () => {
    renderRoom();
    const view = within(screen.getByRole("group", { name: "View" }));
    const chat = view.getByRole("button", { name: "Chat" });
    const members = view.getByRole("button", { name: "Members" });
    view.getByRole("button", { name: "Agents" });
    expect(chat.getAttribute("aria-pressed")).toBe("true");
    const panel = element(document.querySelector(".room-phone-members"));
    expect(panel.getAttribute("aria-label")).toBe("Members");
    expect(panel.hidden).toBe(true);
    expect(seen.members).not.toBeNull();
    await settle(() => fireEvent.click(members));
    expect(members.getAttribute("aria-pressed")).toBe("true");
    expect(chat.getAttribute("aria-pressed")).toBe("false");
    expect(panel.hidden).toBe(false);
    expect(within(panel).getByTestId("members-double")).toBeTruthy();
  });
});
