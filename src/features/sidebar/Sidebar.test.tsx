import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { Sidebar, type SidebarProps } from "./Sidebar";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function renderSidebar(rooms: RoomSummary[], change: Partial<SidebarProps> = {}): SidebarProps {
  const props: SidebarProps = {
    rooms,
    activeRoomId: null,
    onSelect: vi.fn(),
    onNewRoom: vi.fn(),
    onTemplates: vi.fn(),
    ...change,
  };
  render(<Sidebar {...props} />);
  return props;
}

function row(name: string): HTMLElement {
  return screen.getByRole("button", { name: new RegExp(`^${name}`) });
}

describe("the rows", () => {
  test("one row for each room, in the order of creation", () => {
    renderSidebar([
      summary({ id: "c", name: "Third", createdAt: 30 }),
      summary({ id: "a", name: "First", createdAt: 10 }),
      summary({ id: "b2", name: "Second B", createdAt: 20 }),
      summary({ id: "b1", name: "Second A", createdAt: 20 }),
    ]);
    const names = within(screen.getByRole("navigation", { name: "Rooms" }))
      .getAllByRole("listitem")
      .map((item) => item.querySelector(".sidebar-room-name")?.textContent);
    // The same time of creation: the ID decides.
    expect(names).toEqual(["First", "Second A", "Second B", "Third"]);
  });

  test.each([
    [{ state: "running", quiet: false }, "Running"],
    [{ state: "running", quiet: true }, "Quiet"],
    [{ state: "paused", quiet: false }, "Paused"],
    [{ state: "paused", quiet: true }, "Paused"],
    [{ state: "closed", quiet: false }, "Closed"],
  ] as const)("the state label of %o is %s", (change, label) => {
    renderSidebar([summary({ ...change, hasModerator: true })]);
    expect(row("Review loop").textContent).toBe(`Review loop, ${label}`);
  });

  test("the unread count is lastSeq - readSeq; no count when it is 0", () => {
    renderSidebar([
      summary({ id: "a", name: "Busy", lastSeq: 12, readSeq: 9, hasModerator: true }),
      summary({ id: "b", name: "Seen", lastSeq: 4, readSeq: 4, hasModerator: true }),
    ]);
    expect(within(row("Busy")).getByTestId("unread").textContent).toBe(", 3 unread");
    expect(row("Busy").textContent).toBe("Busy, Running, 3 unread");
    expect(within(row("Seen")).queryByTestId("unread")).toBeNull();
  });

  test("the row of the room that shows has no unread count; the badge stays", () => {
    renderSidebar([summary({ lastSeq: 12, readSeq: 9, needsRouting: 1 })], {
      activeRoomId: "room-1",
    });
    expect(within(row("Review loop")).queryByTestId("unread")).toBeNull();
    expect(within(row("Review loop")).getByTestId("needs-routing")).toBeTruthy();
  });

  test("the badge counts the messages that wait for the human; no badge when it is 0 (design-m5 15.5)", () => {
    renderSidebar([
      summary({ id: "a", name: "Routing", needsRouting: 2 }),
      summary({ id: "b", name: "Calm", needsRouting: 0 }),
    ]);
    const badge = within(row("Routing")).getByTestId("needs-routing");
    expect(badge.textContent).toBe(", 2 wait for your decision");
    expect(badge.className).toContain("badge-warning");
    expect(within(row("Calm")).queryByTestId("needs-routing")).toBeNull();
  });

  test("the badge shows the count of agents that need approval; no badge when it is 0", () => {
    renderSidebar([
      summary({ id: "a", name: "Waiting", needsApproval: 2 }),
      summary({ id: "b", name: "One", needsApproval: 1, createdAt: 2 }),
      summary({ id: "c", name: "Calm", needsApproval: 0, createdAt: 3 }),
    ]);
    const badge = within(row("Waiting")).getByTestId("needs-approval");
    expect(badge.textContent).toBe(", 2 agents need approval");
    expect(badge.className).toContain("badge-warning");
    expect(within(row("One")).getByTestId("needs-approval").textContent).toBe(
      ", 1 agent needs approval",
    );
    expect(within(row("Calm")).queryByTestId("needs-approval")).toBeNull();
  });

  test("the active room also shows its approval badge", () => {
    renderSidebar([summary({ id: "a", name: "Waiting", needsApproval: 1 })], {
      activeRoomId: "a",
    });
    expect(within(row("Waiting")).getByTestId("needs-approval")).toBeTruthy();
  });

  test("the active room is the current row; a click selects a room", () => {
    const props = renderSidebar(
      [summary({ id: "a", name: "One" }), summary({ id: "b", name: "Two", createdAt: 2 })],
      { activeRoomId: "a" },
    );
    expect(row("One").getAttribute("aria-current")).toBe("page");
    expect(row("Two").getAttribute("aria-current")).toBeNull();
    fireEvent.click(row("Two"));
    expect(props.onSelect).toHaveBeenCalledWith("b");
  });
});

describe("M5 (design-m5 15.3, 15.5)", () => {
  test("a room with no moderator has the badge No moderator; a room with one has none", () => {
    renderSidebar([
      summary({ id: "a", name: "Old" }),
      summary({ id: "b", name: "Moderated", hasModerator: true, createdAt: 2 }),
    ]);
    const badge = within(row("Old")).getByTestId("no-moderator");
    expect(badge.textContent).toBe(", No moderator");
    expect(badge.className).toContain("badge-warning");
    expect(within(row("Moderated")).queryByTestId("no-moderator")).toBeNull();
  });

  test.each([
    [{ waiting: 1, needsRouting: 0 }, "Running"],
    [{ waiting: 0, needsRouting: 2 }, "Running"],
    [{ waiting: 0, needsRouting: 0 }, "Quiet"],
  ])("a quiet room with %o shows %s", (change, label) => {
    renderSidebar([summary({ quiet: true, hasModerator: true, ...change })]);
    expect(row("Review loop").querySelector(".sidebar-room-state")?.textContent).toBe(`, ${label}`);
  });

  test("the badge counts only the messages that wait for the human, not those for the moderator", () => {
    renderSidebar([summary({ hasModerator: true, waiting: 3, needsRouting: 1 })]);
    expect(within(row("Review loop")).getByTestId("needs-routing").textContent).toBe(
      ", 1 wait for your decision",
    );
  });
});

describe("the buttons", () => {
  test("New room and Templates call their callbacks", () => {
    const props = renderSidebar([]);
    fireEvent.click(screen.getByRole("button", { name: "New room" }));
    fireEvent.click(screen.getByRole("button", { name: "Templates" }));
    expect(props.onNewRoom).toHaveBeenCalledTimes(1);
    expect(props.onTemplates).toHaveBeenCalledTimes(1);
  });

  test("with no room, the sidebar says so", () => {
    renderSidebar([]);
    expect(screen.getByText("No rooms yet.")).toBeTruthy();
    expect(screen.queryByRole("list")).toBeNull();
  });
});
