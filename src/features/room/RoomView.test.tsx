import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { RoomEventView } from "../../bindings/RoomEventView";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { CoreError } from "../../core/errors";
import type { RoomCache } from "../../state/reducer";
import { HUMAN, member, messages, provider, ROOM_ID, summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { FULL_AUTO_NAME, UNKNOWN_PRESET_NAME } from "../members/PresetWarningBadge";
import { CLOSE_CONFIRM_TEXT } from "./RoomControls";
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

beforeEach(() => {
  resetSeen();
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function cache(change: Partial<RoomCache> = {}): RoomCache {
  return {
    members: { human: HUMAN, impl: member("impl"), rev: member("rev") },
    messages: messages(1, 3),
    activity: { impl: { turnId: "t", text: "Working", tool: null } },
    stale: false,
    events: [],
    eventsFromStart: true,
    ...change,
  };
}

function renderRoom(change: Partial<RoomViewProps> = {}, room: Partial<RoomSummary> = {}) {
  const props: RoomViewProps = {
    summary: summary(room),
    room: cache(),
    providers: [provider("a")],
    messagesError: null,
    providersError: null,
    roomError: null,
    onLoadOlder: vi.fn(() => Promise.resolve()),
    onSend: vi.fn(() => Promise.resolve({ seq: 4, deliveredTo: ["impl"], toHuman: false })),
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
  if (header === null) {
    throw new Error("the room heading is not in a header");
  }
  return header;
}

describe("the props of the parts", () => {
  test("Timeline gets the paging props: onLoadOlder, and hasOlder when the first seq is above 1", async () => {
    const props = renderRoom({ room: cache({ messages: messages(4, 6) }) });
    expect(seen.timeline?.hasOlder).toBe(true);
    await seen.timeline?.onLoadOlder?.();
    expect(props.onLoadOlder).toHaveBeenCalledTimes(1);
    cleanup();
    renderRoom({ room: cache({ messages: messages(1, 3) }) });
    expect(seen.timeline?.hasOlder).toBe(false);
    cleanup();
    renderRoom({ room: cache({ messages: [] }) });
    expect(seen.timeline?.hasOlder).toBe(false);
  });

  test("hasOlder also when the first message is #1 and room events of it are missing (#260)", async () => {
    const event = (id: number, atSeq: number): RoomEventView => ({
      id,
      roomId: ROOM_ID,
      atSeq,
      kind: { type: "resumed" },
      createdAt: id,
    });
    const props = renderRoom({
      room: cache({ messages: messages(1, 3), events: [event(7, 1)], eventsFromStart: false }),
    });
    expect(seen.timeline?.hasOlder).toBe(true);
    await seen.timeline?.onLoadOlder?.();
    expect(props.onLoadOlder).toHaveBeenCalledTimes(1);
    cleanup();
    // The cache starts at the first room event of the room.
    renderRoom({
      room: cache({ messages: messages(1, 3), events: [event(7, 1)], eventsFromStart: true }),
    });
    expect(seen.timeline?.hasOlder).toBe(false);
    cleanup();
    // No message: each room event shows, so one with `atSeq` 0 can be missing.
    renderRoom({ room: cache({ messages: [], events: [event(7, 0)], eventsFromStart: false }) });
    expect(seen.timeline?.hasOlder).toBe(true);
  });

  test("Timeline gets the messages and the members by ID", () => {
    const props = renderRoom();
    expect(seen.timeline?.messages).toBe(props.room.messages);
    expect(seen.timeline?.members).toBe(props.room.members);
  });

  test("Composer and MembersPanel get each member, also the human, in snapshot order", () => {
    renderRoom();
    expect(seen.composer?.members.map((item) => item.id)).toEqual(["human", "impl", "rev"]);
    expect(seen.members?.members.map((item) => item.id)).toEqual(["human", "impl", "rev"]);
  });

  test("a removed member goes to MembersPanel, not to Composer, and gives no Full auto badge", () => {
    renderRoom({
      room: cache({
        members: {
          human: HUMAN,
          gone: member("gone", { removed: true }),
          impl: member("impl", { permissionPreset: "edit_worktree" }),
        },
      }),
    });
    expect(seen.members?.members.map((item) => item.id)).toEqual(["human", "gone", "impl"]);
    expect(seen.composer?.members.map((item) => item.id)).toEqual(["human", "impl"]);
    expect(within(roomHeader()).queryByText(FULL_AUTO_NAME)).toBeNull();
    expect(within(roomHeader()).queryByText(UNKNOWN_PRESET_NAME)).toBeNull();
  });

  test("MembersPanel gets the providers, the activity and onRetry", async () => {
    const props = renderRoom();
    expect(seen.members?.providers).toBe(props.providers);
    expect(seen.members?.activity).toBe(props.room.activity);
    await seen.members?.onRetry("impl");
    expect(props.onRetry).toHaveBeenCalledWith("impl");
  });

  test.each([
    ["running", false],
    // PRD F7: messages keep queuing in a paused room, so the human can still post.
    ["paused", false],
    ["closed", true],
  ] as const)("Composer is disabled when the room is %s: %s", (state, disabled) => {
    renderRoom({}, { state });
    expect(seen.composer?.disabled).toBe(disabled);
  });

  test("onSend of Composer posts the draft and resolves with no value", async () => {
    const props = renderRoom();
    const draft = { to: ["impl"], body: "Go", kind: null, replyTo: null, urgent: false };
    await expect(seen.composer?.onSend(draft)).resolves.toBeUndefined();
    expect(props.onSend).toHaveBeenCalledWith(draft);
  });

  test("onSend of Composer rejects with the CoreError of the command", async () => {
    const error = new CoreError("invalid", "unknown member");
    renderRoom({ onSend: () => Promise.reject(error) });
    await expect(
      seen.composer?.onSend({ to: ["x"], body: "Go", kind: null, replyTo: null, urgent: false }),
    ).rejects.toBe(error);
  });
});

describe("the room header", () => {
  test("shows the name, the state, the brief, and gets the focus", () => {
    renderRoom();
    const heading = screen.getByRole("heading", { name: "Review loop" });
    expect(document.activeElement).toBe(heading);
    expect(within(roomHeader()).getByText("Running")).toBeTruthy();
    expect(within(roomHeader()).getByRole("region", { name: "Brief" }).textContent).toBe(
      "Fix the parser.",
    );
  });

  test("the keyboard can reach the brief box, which scrolls (styles.css)", () => {
    renderRoom();
    const brief = within(roomHeader()).getByRole("region", { name: "Brief" });
    expect(brief.tabIndex).toBe(0);
    expect(brief.className).toBe("room-brief");
  });

  test("an empty brief shows no brief box", () => {
    renderRoom({}, { brief: "" });
    expect(within(roomHeader()).queryByRole("region", { name: "Brief" })).toBeNull();
  });

  test("shows the Full auto badge when an agent is on Full auto", () => {
    renderRoom();
    expect(within(roomHeader()).getByText("Full auto")).toBeTruthy();
    // A safety signal: a text that says what it means, and an icon. The
    // member cards show the same badge (src/features/members).
    const badge = within(roomHeader()).getByText(FULL_AUTO_NAME).closest(".member-warning");
    expect(badge?.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");
  });

  test.each([
    ["no preset", null],
    ["an unknown preset", JSON.parse('"turbo"')],
  ])("shows the Safety unknown badge for an agent with %s (it fails closed)", (_, preset) => {
    renderRoom({
      room: cache({
        members: { human: HUMAN, impl: member("impl", { permissionPreset: preset }) },
      }),
    });
    expect(within(roomHeader()).getByText(UNKNOWN_PRESET_NAME)).toBeTruthy();
    expect(within(roomHeader()).queryByText(FULL_AUTO_NAME)).toBeNull();
  });

  test("shows no Full auto badge when no agent is on Full auto", () => {
    renderRoom({
      room: cache({
        members: { human: HUMAN, impl: member("impl", { permissionPreset: "edit_worktree" }) },
      }),
    });
    expect(within(roomHeader()).queryByText(FULL_AUTO_NAME)).toBeNull();
    expect(within(roomHeader()).queryByText(UNKNOWN_PRESET_NAME)).toBeNull();
  });
});

describe("notices", () => {
  test("a failed read of the room while it shows (a resync) shows its error and Read again", async () => {
    const props = renderRoom({
      roomError: new CoreError("unavailable", "the hub stopped at /Users/someone/x"),
    });
    const timeline = screen.getByRole("region", { name: "Timeline" });
    const alert = within(timeline).getByRole("alert");
    expect(alert.textContent).toContain("The room could not be read again");
    // A home directory shows as ~ (issue #147).
    expect(alert.textContent).toContain("the hub stopped at ~/x");
    expect(alert.textContent).not.toContain("someone");
    await act(async () => {
      fireEvent.click(within(alert).getByRole("button", { name: "Read again" }));
    });
    expect(props.onReload).toHaveBeenCalledTimes(1);
  });

  test("a stale cache shows that the missing messages are read", () => {
    renderRoom({ room: cache({ stale: true }) });
    expect(screen.getByRole("status").textContent).toBe("Reading the missing messages…");
  });

  test("a failed read of the messages shows its error and Read again", async () => {
    const props = renderRoom({
      room: cache({ stale: true }),
      messagesError: new CoreError("unavailable", "cannot read /home/someone/db"),
    });
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("Some messages could not be read: cannot read ~/db");
    expect(alert.textContent).not.toContain("someone");
    expect(screen.queryByRole("status")).toBeNull();
    await act(async () => {
      fireEvent.click(within(alert).getByRole("button", { name: "Read again" }));
    });
    expect(props.onReload).toHaveBeenCalledTimes(1);
  });

  test("a failed read of the providers shows its error and Try again", async () => {
    const props = renderRoom({
      providersError: new CoreError("io", "probe of /Users/someone/bin/cli timed out"),
    });
    const members = screen.getByRole("complementary", { name: "Members" });
    const alert = within(members).getByRole("alert");
    expect(alert.textContent).toContain(
      "The providers could not be read: probe of ~/bin/cli timed out",
    );
    expect(alert.textContent).not.toContain("someone");
    await act(async () => {
      fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    });
    expect(props.onReload).toHaveBeenCalledTimes(1);
  });
});

test("the timeline slot holds the timeline and the composer is below it", () => {
  renderRoom();
  const timeline = screen.getByRole("region", { name: "Timeline" });
  const parts = within(timeline).getAllByTestId(/-double$/);
  expect(parts.map((part) => part.dataset.testid)).toEqual(["timeline-double", "composer-double"]);
  const members = screen.getByRole("complementary", { name: "Members" });
  expect(within(members).getByTestId("members-double")).toBeTruthy();
});

describe("the M2 props of the parts", () => {
  test("Timeline gets the room events, the summary and the moderation calls", async () => {
    const calls = fakeRoomCalls({
      decide: vi.fn(() => Promise.resolve()),
      continueMessage: vi.fn(() => Promise.resolve()),
      answerClose: vi.fn(() => Promise.resolve()),
    });
    const events = [
      { id: 1, roomId: "room-1", atSeq: 2, kind: { type: "closed" as const }, createdAt: 1 },
    ];
    renderRoom({ calls, room: cache({ events }) }, { needsRouting: 2 });
    expect(seen.timeline?.events).toBe(events);
    expect(seen.timeline?.room.needsRouting).toBe(2);
    await seen.timeline?.onDecide(3, { action: "refuse", reason: "done" });
    await seen.timeline?.onContinue(4);
    await seen.timeline?.onAnswerClose(false);
    expect(calls.decide).toHaveBeenCalledWith(3, { action: "refuse", reason: "done" });
    expect(calls.continueMessage).toHaveBeenCalledWith(4);
    expect(calls.answerClose).toHaveBeenCalledWith(false);
  });

  test("MembersPanel gets the room, the repository of inspect_repo and the member calls", async () => {
    const info = {
      path: "/work/repo",
      isGit: true,
      missing: false,
      toplevel: "/work/repo",
      branch: "main",
      branches: ["main"],
      dirty: false,
      error: null,
    };
    const calls = fakeRoomCalls({
      inspectRepo: vi.fn(() => Promise.resolve(info)),
      removeMember: vi.fn(() => Promise.resolve()),
      saveTemplate: vi.fn(() => Promise.resolve()),
    });
    renderRoom({ calls });
    expect(seen.members?.repo).toBeNull();
    await act(async () => undefined);
    expect(calls.inspectRepo).toHaveBeenCalledTimes(1);
    expect(calls.inspectRepo).toHaveBeenCalledWith("/work/repo");
    expect(seen.members?.repo).toEqual(info);
    expect(seen.members?.room.id).toBe("room-1");
    await seen.members?.onRemove("impl");
    await seen.members?.onSaveTemplate("Loop", true);
    expect(calls.removeMember).toHaveBeenCalledWith("impl");
    expect(calls.saveTemplate).toHaveBeenCalledWith("Loop", true);
  });

  test("a room with no repository reads none, and a failed read gives no repository", async () => {
    const inspectRepo = vi.fn(() => Promise.reject(new CoreError("io", "no git")));
    renderRoom({ calls: fakeRoomCalls({ inspectRepo }) }, { repoPath: null });
    await act(async () => undefined);
    expect(inspectRepo).not.toHaveBeenCalled();
    cleanup();
    renderRoom({ calls: fakeRoomCalls({ inspectRepo }) });
    await act(async () => undefined);
    expect(inspectRepo).toHaveBeenCalledTimes(1);
    expect(seen.members?.repo).toBeNull();
  });
});

describe("the room controls", () => {
  function controls(): HTMLElement {
    return within(roomHeader()).getByRole("group", { name: "Room controls" });
  }

  function buttons(): string[] {
    return within(controls())
      .getAllByRole("button")
      .map((button) => button.textContent ?? "");
  }

  test.each([
    ["running", ["Pause", "Close", "Room settings"]],
    ["paused", ["Resume", "Close", "Room settings"]],
    ["closed", ["Reopen"]],
  ] as const)("a %s room has the buttons %j", (state, expected) => {
    renderRoom({}, { state, pauseReason: state === "paused" ? "human" : null });
    expect(buttons()).toEqual(expected);
  });

  test.each([
    ["running", "Pause", "pause"],
    ["paused", "Resume", "resume"],
    ["closed", "Reopen", "reopen"],
  ] as const)("in a %s room, %s sends %s", async (state, label, action) => {
    const setRoomState = vi.fn(() => Promise.resolve());
    renderRoom({ calls: fakeRoomCalls({ setRoomState }) }, { state });
    await act(async () => {
      fireEvent.click(within(controls()).getByRole("button", { name: label }));
    });
    expect(setRoomState).toHaveBeenCalledWith(action);
  });

  test.each(["running", "paused"] as const)(
    "Close in a %s room asks for a confirmation first",
    async (state) => {
      const setRoomState = vi.fn(() => Promise.resolve());
      renderRoom({ calls: fakeRoomCalls({ setRoomState }) }, { state });
      fireEvent.click(within(controls()).getByRole("button", { name: "Close" }));
      expect(setRoomState).not.toHaveBeenCalled();
      const confirm = within(roomHeader()).getByRole("region", { name: "Close the room" });
      expect(confirm.textContent).toContain(CLOSE_CONFIRM_TEXT);
      expect(document.activeElement).toBe(
        within(confirm).getByRole("button", { name: "Close the room" }),
      );
      // Cancel closes the question and sends nothing.
      fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
      expect(within(roomHeader()).queryByRole("region", { name: "Close the room" })).toBeNull();
      expect(setRoomState).not.toHaveBeenCalled();
      fireEvent.click(within(controls()).getByRole("button", { name: "Close" }));
      await act(async () => {
        fireEvent.click(within(roomHeader()).getByRole("button", { name: "Close the room" }));
      });
      expect(setRoomState).toHaveBeenCalledWith("close");
      expect(within(roomHeader()).queryByRole("region", { name: "Close the room" })).toBeNull();
    },
  );

  test("an error shows near the controls, and a new action clears it", async () => {
    let fail = true;
    const setRoomState = vi.fn(() =>
      fail
        ? Promise.reject(new CoreError("invalid", "the turn budget of /Users/someone is used"))
        : Promise.resolve(),
    );
    renderRoom({ calls: fakeRoomCalls({ setRoomState }) }, { state: "paused" });
    await act(async () => {
      fireEvent.click(within(controls()).getByRole("button", { name: "Resume" }));
    });
    const alert = within(roomHeader()).getByRole("alert");
    expect(alert.textContent).toBe("the turn budget of ~ is used");
    expect(alert.closest(".room-controls")).not.toBeNull();
    fail = false;
    await act(async () => {
      fireEvent.click(within(controls()).getByRole("button", { name: "Resume" }));
    });
    expect(within(roomHeader()).queryByRole("alert")).toBeNull();
  });

  test("the buttons are disabled while an action runs", async () => {
    let finish: () => void = () => undefined;
    const setRoomState = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          finish = resolve;
        }),
    );
    renderRoom({ calls: fakeRoomCalls({ setRoomState }) });
    fireEvent.click(within(controls()).getByRole("button", { name: "Pause" }));
    expect(within(controls()).getByRole("button", { name: "Pause" })).toHaveProperty(
      "disabled",
      true,
    );
    await act(async () => finish());
    expect(within(controls()).getByRole("button", { name: "Pause" })).toHaveProperty(
      "disabled",
      false,
    );
  });

  test.each([
    ["human", "Paused by you"],
    ["turn_budget", "Paused: the turn budget is used"],
  ] as const)("a room paused for %s shows the reason", (reason, text) => {
    renderRoom({}, { state: "paused", pauseReason: reason });
    expect(within(roomHeader()).getByText(text)).toBeTruthy();
    expect(within(roomHeader()).getByText("Paused")).toBeTruthy();
  });

  test("a running room shows no reason; a quiet room shows Quiet", () => {
    renderRoom({}, { quiet: true });
    expect(within(roomHeader()).getByText("Quiet")).toBeTruthy();
    expect(within(roomHeader()).queryByText(/^Paused/)).toBeNull();
  });

  test("Room settings opens RoomSettings with the room and the save call", async () => {
    const updateRoom = vi.fn(() => Promise.resolve());
    renderRoom({ calls: fakeRoomCalls({ updateRoom }) });
    expect(seen.roomSettings).toBeNull();
    const toggle = within(controls()).getByRole("button", { name: "Room settings" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(screen.getByRole("region", { name: "Room settings" })).toBeTruthy();
    expect(seen.roomSettings?.room.id).toBe("room-1");
    const patch = { brief: "New brief", settings: null };
    await seen.roomSettings?.onSave(patch);
    expect(updateRoom).toHaveBeenCalledWith(patch);
    act(() => seen.roomSettings?.onClose());
    expect(screen.queryByRole("region", { name: "Room settings" })).toBeNull();
  });

  test("a room that closes hides its settings", () => {
    const props: RoomViewProps = {
      summary: summary(),
      room: cache(),
      providers: [],
      messagesError: null,
      providersError: null,
      roomError: null,
      onLoadOlder: () => Promise.resolve(),
      onSend: () => Promise.resolve(),
      onRetry: () => Promise.resolve(),
      onReload: () => Promise.resolve(),
      calls: fakeRoomCalls(),
    };
    const { rerender } = render(<RoomView {...props} />);
    fireEvent.click(within(controls()).getByRole("button", { name: "Room settings" }));
    expect(screen.getByRole("region", { name: "Room settings" })).toBeTruthy();
    rerender(<RoomView {...props} summary={summary({ state: "closed" })} />);
    expect(screen.queryByRole("region", { name: "Room settings" })).toBeNull();
    expect(buttons()).toEqual(["Reopen"]);
    // Reopen does not bring the settings back.
    rerender(<RoomView {...props} summary={summary({ state: "running" })} />);
    expect(screen.queryByRole("region", { name: "Room settings" })).toBeNull();
    expect(
      within(controls())
        .getByRole("button", { name: "Room settings" })
        .getAttribute("aria-expanded"),
    ).toBe("false");
  });

  test("a room that the core closes drops the Close question; Reopen does not bring it back", () => {
    const props: RoomViewProps = {
      summary: summary(),
      room: cache(),
      providers: [],
      messagesError: null,
      providersError: null,
      roomError: null,
      onLoadOlder: () => Promise.resolve(),
      onSend: () => Promise.resolve(),
      onRetry: () => Promise.resolve(),
      onReload: () => Promise.resolve(),
      calls: fakeRoomCalls(),
    };
    const { rerender } = render(<RoomView {...props} />);
    fireEvent.click(within(controls()).getByRole("button", { name: "Close" }));
    expect(within(roomHeader()).getByRole("region", { name: "Close the room" })).toBeTruthy();
    // An accepted close proposal closes the room with no click here.
    rerender(<RoomView {...props} summary={summary({ state: "closed" })} />);
    rerender(<RoomView {...props} summary={summary({ state: "running" })} />);
    expect(within(roomHeader()).queryByRole("region", { name: "Close the room" })).toBeNull();
    expect(within(controls()).getByRole("button", { name: "Close" })).toHaveProperty(
      "disabled",
      false,
    );
  });
});
