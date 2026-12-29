// The room switch "Full auto for every agent" in the room header, in the room
// settings and in the room list (#500; docs/design-m3.md, section 19.9).

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { RoomCache } from "../../state/reducer";
import { HUMAN, member, messages, provider, summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { FULL_AUTO_NAME, ROOM_FULL_AUTO_NAME } from "../members/PresetWarningBadge";
import { FULL_AUTO_SWITCH_LABEL } from "../roomSettings/FullAutoSwitch";
import { Sidebar } from "../sidebar/Sidebar";
import { RoomView, type RoomViewProps } from "./RoomView";
import { fakeRoomCalls, resetSeen } from "./testDoubles";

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

/** Two agents on their own presets (not Full auto) and a moderator. */
function cache(): RoomCache {
  return {
    members: {
      human: HUMAN,
      impl: member("impl", { permissionPreset: "ask" }),
      rev: member("rev", { permissionPreset: "edit_worktree" }),
      mod: member("mod", { permissionPreset: "ask", isModerator: true, role: "moderator" }),
    },
    messages: messages(1, 1),
    activity: {},
    stale: false,
    events: [],
    eventsFromStart: true,
  };
}

function renderRoom(room: Partial<RoomSummary>, change: Partial<RoomViewProps> = {}) {
  const props: RoomViewProps = {
    summary: summary(room),
    room: cache(),
    providers: [provider("a")],
    messagesError: null,
    providersError: null,
    roomError: null,
    onLoadOlder: vi.fn(() => Promise.resolve()),
    onSend: vi.fn(() => Promise.resolve({ seq: 2, deliveredTo: [], toHuman: false })),
    onRetry: vi.fn(() => Promise.resolve()),
    onReload: vi.fn(() => Promise.resolve()),
    calls: fakeRoomCalls(),
    ...change,
  };
  render(<RoomView {...props} />);
  return props;
}

function roomHeader(): HTMLElement {
  const header = screen.getByRole("heading", { name: "Review loop" }).closest("header");
  if (header === null) throw new Error("the room heading is not in a header");
  return header;
}

describe("the room header", () => {
  test("says Full auto with the switch on, as words and not only a colour", () => {
    renderRoom({ fullAuto: true });
    const header = roomHeader();
    const badge = within(header).getByText(ROOM_FULL_AUTO_NAME).closest(".member-warning");
    expect(badge?.textContent).toContain("Full auto");
    expect(badge?.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");
    // The badge of the switch takes the place of the badge of the agents.
    expect(within(header).queryByText(FULL_AUTO_NAME)).toBeNull();
  });

  test("has no Full auto badge with the switch off and no agent on Full auto", () => {
    renderRoom({ fullAuto: false });
    expect(within(roomHeader()).queryByText(ROOM_FULL_AUTO_NAME)).toBeNull();
    expect(within(roomHeader()).queryByText(FULL_AUTO_NAME)).toBeNull();
  });
});

describe("the room settings", () => {
  function openSettings(): void {
    fireEvent.click(within(roomHeader()).getByRole("button", { name: "Room settings" }));
  }

  test("the switch names the agents but not the moderator, and sends its own command", async () => {
    const setRoomFullAuto = vi.fn(() => Promise.resolve());
    renderRoom({ fullAuto: false }, { calls: fakeRoomCalls({ setRoomFullAuto }) });
    openSettings();
    const region = screen.getByRole("region", { name: FULL_AUTO_SWITCH_LABEL });
    fireEvent.click(within(region).getByRole("checkbox"));
    const dialog = screen.getByRole("dialog");
    const names = within(dialog)
      .getAllByRole("listitem")
      .map((item) => item.textContent);
    expect(names).toEqual(["impl", "rev"]);
    expect(dialog.textContent).toContain("A request that waits in the approvals tray still waits");
    await act(async () => {
      fireEvent.click(within(dialog).getByRole("button", { name: "Turn on Full auto" }));
    });
    expect(setRoomFullAuto).toHaveBeenCalledWith(true, false);
  });

  test("off sends the stored value as the expected value", async () => {
    const setRoomFullAuto = vi.fn(() => Promise.resolve());
    renderRoom({ fullAuto: true }, { calls: fakeRoomCalls({ setRoomFullAuto }) });
    openSettings();
    const region = screen.getByRole("region", { name: FULL_AUTO_SWITCH_LABEL });
    await act(async () => {
      fireEvent.click(within(region).getByRole("checkbox"));
    });
    expect(setRoomFullAuto).toHaveBeenCalledWith(false, true);
  });
});

describe("the room list", () => {
  test("shows Full auto next to the name of a room with the switch on", () => {
    render(
      <Sidebar
        rooms={[
          summary({ id: "a", name: "On", fullAuto: true, createdAt: 1 }),
          summary({ id: "b", name: "Off", fullAuto: false, createdAt: 2 }),
        ]}
        activeRoomId={null}
        onSelect={vi.fn()}
        onNewRoom={vi.fn()}
        onTemplates={vi.fn()}
      />,
    );
    const on = screen.getByRole("button", { name: /^On/ });
    expect(within(on).getByTestId("full-auto").textContent).toBe(", Full auto for every agent");
    expect(on.textContent).toContain("Full auto");
    const off = screen.getByRole("button", { name: /^Off/ });
    expect(within(off).queryByTestId("full-auto")).toBeNull();
  });
});
