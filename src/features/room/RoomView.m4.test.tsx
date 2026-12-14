// The M4 glue of `RoomView` (docs/design-m4.md, sections 8.2, 8.3 and
// 14.3): the room actions get their calls for each room state, and the
// composer gets `roomRunning`.

import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { RoomState } from "../../bindings/RoomState";
import type { RoomCache } from "../../state/reducer";
import { HUMAN, member, messages, provider, summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { RoomView, type RoomViewProps } from "./RoomView";
import { fakeRoomCalls, resetSeen, seen } from "./testDoubles";

// This test checks the props that RoomView gives, not the output of the parts.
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
vi.mock("../roomSettings/RoomActions", async () => ({
  RoomActions: (await import("./testDoubles")).RoomActionsDouble,
}));

beforeEach(() => {
  resetSeen();
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const STATES: RoomState[] = ["running", "paused", "closed"];

function cache(): RoomCache {
  return {
    members: {
      human: HUMAN,
      impl: member("impl"),
      gone: member("gone", { removed: true }),
    },
    messages: messages(1, 3),
    activity: {},
    stale: false,
    events: [],
    eventsFromStart: true,
  };
}

function renderRoom(state: RoomState, change: Partial<RoomViewProps> = {}): RoomViewProps {
  const props: RoomViewProps = {
    summary: summary({ state }),
    room: cache(),
    providers: [provider("a")],
    messagesError: null,
    providersError: null,
    roomError: null,
    onLoadOlder: () => Promise.resolve(),
    onSend: () => Promise.resolve({ seq: 4, deliveredTo: ["impl"], toHuman: false }),
    onRetry: () => Promise.resolve(),
    onReload: () => Promise.resolve(),
    calls: fakeRoomCalls(),
    ...change,
  };
  render(<RoomView {...props} />);
  return props;
}

describe("the room actions (design-m4 8.2, 8.3)", () => {
  test.each(STATES)("a %s room mounts them with the room and each member", (state) => {
    renderRoom(state);
    expect(seen.roomActions?.room.state).toBe(state);
    // Also a removed member: its worktree stays on disk after a delete.
    expect(seen.roomActions?.members.map((item) => item.id)).toEqual(["human", "impl", "gone"]);
  });

  test("Export and Delete go to the calls of the room", async () => {
    const receipt = { path: "/out/room.md", bytes: 12 };
    const exportRoom = vi.fn(() => Promise.resolve(receipt));
    const deleteRoom = vi.fn(() => Promise.resolve());
    renderRoom("closed", { calls: fakeRoomCalls({ exportRoom, deleteRoom }) });
    await expect(seen.roomActions?.onExport("markdown")).resolves.toEqual(receipt);
    expect(exportRoom).toHaveBeenCalledWith("markdown");
    await seen.roomActions?.onDelete();
    expect(deleteRoom).toHaveBeenCalledTimes(1);
  });
});

describe("the composer (design-m4 7.1, 14.3)", () => {
  test.each(STATES)("a %s room gives roomRunning", (state) => {
    renderRoom(state);
    expect(seen.composer?.roomRunning).toBe(state === "running");
  });
});
