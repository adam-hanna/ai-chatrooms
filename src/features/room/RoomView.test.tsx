import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { CoreError } from "../../core/errors";
import type { RoomCache } from "../../state/reducer";
import { HUMAN, member, messages, provider, summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { FULL_AUTO_NAME, UNKNOWN_PRESET_NAME } from "../members/PresetWarningBadge";
import { RoomView, type RoomViewProps } from "./RoomView";
import { resetSeen, seen } from "./testDoubles";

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
    ["paused", true],
    ["closed", true],
  ] as const)("Composer is disabled when the room is %s: %s", (state, disabled) => {
    renderRoom({}, { state });
    expect(seen.composer?.disabled).toBe(disabled);
  });

  test("onSend of Composer posts the draft and resolves with no value", async () => {
    const props = renderRoom();
    const draft = { to: ["impl"], body: "Go", kind: null, replyTo: null };
    await expect(seen.composer?.onSend(draft)).resolves.toBeUndefined();
    expect(props.onSend).toHaveBeenCalledWith(draft);
  });

  test("onSend of Composer rejects with the CoreError of the command", async () => {
    const error = new CoreError("invalid", "unknown member");
    renderRoom({ onSend: () => Promise.reject(error) });
    await expect(
      seen.composer?.onSend({ to: ["x"], body: "Go", kind: null, replyTo: null }),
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
