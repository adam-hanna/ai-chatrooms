// The M2 parts of the members panel (PRD 11.4, F2, 8.7; docs/design-m2.md,
// sections 9, 11.4 and 11.5; #211).

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { NewMember } from "../../bindings/NewMember";
import type { WorktreeStatus } from "../../bindings/WorktreeStatus";
import { CoreError } from "../../core/errors";
import { deferred, HUMAN, member, provider, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { UNKNOWN_CHANGES } from "./MemberActions";
import { MembersPanel } from "./MembersPanel";
import { type PanelProps, ROOM_PROPS } from "./testing";
import { WORKTREE_READ_INTERVAL_MS } from "./useWorktreeStatus";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function renderPanel(change: Partial<PanelProps> = {}) {
  const props: PanelProps = {
    members: [HUMAN, member("impl")],
    providers: [provider("provider-a")],
    activity: {},
    onRetry: vi.fn(() => Promise.resolve()),
    ...ROOM_PROPS,
    ...change,
  };
  const view = render(<MembersPanel {...props} />);
  return {
    ...view,
    props,
    update(next: Partial<PanelProps>) {
      Object.assign(props, next);
      view.rerender(<MembersPanel {...props} />);
    },
  };
}

function card(name: string): HTMLElement {
  return screen.getByRole("article", { name });
}

function status(memberId: string, change: Partial<WorktreeStatus> = {}): WorktreeStatus {
  return {
    memberId,
    path: `/work/repo/.aichatrooms/worktrees/room-abc123/${memberId}`,
    branch: `aichatrooms/room-abc123/${memberId}`,
    exists: true,
    base: "main",
    ahead: 3,
    dirty: false,
    unconvertedFilters: [],
    ...change,
  };
}

/** A member with a worktree. */
function withWorktree(id: string, change: Partial<MemberView> = {}): MemberView {
  return member(id, {
    worktreePath: `/work/repo/.aichatrooms/worktrees/room-abc123/${id}`,
    branch: `aichatrooms/room-abc123/${id}`,
    ...change,
  });
}

describe("the card", () => {
  test("the moderator has the mark, another agent not", () => {
    renderPanel({ members: [member("lead", { isModerator: true }), member("impl")] });
    expect(within(card("lead")).getByText("Moderator")).toBeTruthy();
    expect(within(card("impl")).queryByText("Moderator")).toBeNull();
  });

  test("a held member shows its hold with the turn limit of the room", () => {
    renderPanel({
      room: summary({ settings: { ...ROOM_PROPS.room.settings, turnsPerAgentPerHour: 7 } }),
      members: [member("impl", { state: "held", hold: { reason: "turn_limit", until: null } })],
    });
    expect(card("impl").querySelector(".member-state")?.textContent).toBe(
      "State: Held: 7 turns in an hour",
    );
  });

  test("a held moderator shows the turn limit of the moderator (design-m5 6.2, review of PR #411)", () => {
    renderPanel({
      room: summary({
        hasModerator: true,
        settings: {
          ...ROOM_PROPS.room.settings,
          turnsPerAgentPerHour: 7,
          moderatorTurnsPerHour: 90,
        },
      }),
      members: [
        member("lead", {
          isModerator: true,
          state: "held",
          hold: { reason: "turn_limit", until: null },
        }),
        member("impl", { state: "held", hold: { reason: "turn_limit", until: null } }),
      ],
    });
    expect(card("lead").querySelector(".member-state")?.textContent).toBe(
      "State: Held: 90 turns in an hour",
    );
    expect(card("impl").querySelector(".member-state")?.textContent).toBe(
      "State: Held: 7 turns in an hour",
    );
  });

  test("a rate-limited member shows Rate limited with its time (#211)", () => {
    const until = new Date();
    until.setHours(14, 5, 0, 0);
    renderPanel({
      members: [
        member("impl", { state: "held", hold: { reason: "rate_limited", until: until.getTime() } }),
      ],
    });
    expect(within(card("impl")).getByText(/Rate limited, next try at 14:05/)).toBeTruthy();
  });
});

describe("Retry of a rate-limited hold (#211)", () => {
  test("shows Retry, and Retry calls onRetry with the member ID", async () => {
    const onRetry = vi.fn(() => Promise.resolve());
    renderPanel({
      members: [member("impl", { state: "held", hold: { reason: "rate_limited", until: null } })],
      onRetry,
    });
    const button = within(card("impl")).getByRole("button", { name: "Retry impl" });
    await settle(() => fireEvent.click(button));
    expect(onRetry.mock.calls).toEqual([["impl"]]);
  });

  test("a refused Retry shows the message of the core", async () => {
    renderPanel({
      members: [member("impl", { state: "held", hold: { reason: "rate_limited", until: null } })],
      onRetry: () => Promise.reject(new CoreError("invalid", "not held")),
    });
    await settle(() =>
      fireEvent.click(within(card("impl")).getByRole("button", { name: "Retry impl" })),
    );
    expect(within(card("impl")).getByRole("alert").textContent).toContain("not held");
  });

  test("another hold has no Retry", () => {
    renderPanel({
      members: [
        member("impl", { state: "held", hold: { reason: "turn_limit", until: 1 } }),
        member("rev", { state: "held", hold: { reason: "room_busy", until: null } }),
      ],
    });
    expect(screen.queryByRole("button", { name: /^Retry/ })).toBeNull();
  });
});

describe("the worktree status", () => {
  test("is read when the panel shows, only for a member with a worktree", async () => {
    const worktreeStatus = vi.fn((id: string) => Promise.resolve(status(id)));
    renderPanel({ members: [HUMAN, withWorktree("impl"), member("rev")], worktreeStatus });
    await settle();
    expect(worktreeStatus.mock.calls).toEqual([["impl"]]);
    const facts = within(card("impl"));
    expect(facts.getByText("aichatrooms/room-abc123/impl")).toBeTruthy();
    expect(facts.getByText("Commits ahead").nextElementSibling?.textContent).toBe("3");
    expect(within(card("rev")).queryByText("Commits ahead")).toBeNull();
  });

  test("an ahead count that git does not know and a dirty worktree say so", async () => {
    const worktreeStatus = vi.fn((id: string) =>
      Promise.resolve(status(id, { ahead: null, dirty: true })),
    );
    renderPanel({ members: [withWorktree("impl")], worktreeStatus });
    await settle();
    expect(within(card("impl")).getByText("Not known")).toBeTruthy();
    expect(within(card("impl")).getByText("Uncommitted changes")).toBeTruthy();
  });

  test("a failed read says so and does not crash", async () => {
    const worktreeStatus = vi.fn(() => Promise.reject(new CoreError("unavailable", "no git")));
    renderPanel({ members: [withWorktree("impl")], worktreeStatus });
    await settle();
    expect(within(card("impl")).getByText("Not known: the status could not be read")).toBeTruthy();
  });

  test("is read again after a turn, at most once each 10 s for each member", async () => {
    vi.useFakeTimers();
    let ahead = 0;
    const worktreeStatus = vi.fn((id: string) => Promise.resolve(status(id, { ahead })));
    const view = renderPanel({ members: [withWorktree("impl")], worktreeStatus });
    await settle();
    expect(worktreeStatus).toHaveBeenCalledTimes(1);

    // A turn ends 1 s later: the read waits for the end of the 10 s.
    await settle(() => vi.advanceTimersByTime(1000));
    view.update({ members: [withWorktree("impl", { state: "running" })] });
    ahead = 2;
    view.update({ members: [withWorktree("impl", { state: "idle" })] });
    // Two more turns in the same 10 s give no more reads.
    view.update({ members: [withWorktree("impl", { state: "running" })] });
    view.update({ members: [withWorktree("impl", { state: "idle" })] });
    await settle();
    expect(worktreeStatus).toHaveBeenCalledTimes(1);

    await settle(() => vi.advanceTimersByTime(WORKTREE_READ_INTERVAL_MS - 1000 - 1));
    expect(worktreeStatus).toHaveBeenCalledTimes(1);
    await settle(() => vi.advanceTimersByTime(1));
    expect(worktreeStatus).toHaveBeenCalledTimes(2);
    expect(within(card("impl")).getByText("Commits ahead").nextElementSibling?.textContent).toBe(
      "2",
    );

    // A change that is not the end of a turn reads nothing.
    view.update({ members: [withWorktree("impl", { pendingDeliveries: 1 })] });
    await settle(() => vi.advanceTimersByTime(WORKTREE_READ_INTERVAL_MS * 2));
    expect(worktreeStatus).toHaveBeenCalledTimes(2);
  });

  test("is read again when a start ends (the start can make the worktree again)", async () => {
    vi.useFakeTimers();
    let exists = false;
    const worktreeStatus = vi.fn((id: string) =>
      Promise.resolve(status(id, { exists, dirty: exists ? false : null })),
    );
    const view = renderPanel({
      members: [withWorktree("impl", { state: "starting" })],
      worktreeStatus,
    });
    await settle();
    expect(within(card("impl")).getByText("Not on disk")).toBeTruthy();
    exists = true;
    view.update({ members: [withWorktree("impl", { state: "idle" })] });
    await settle(() => vi.advanceTimersByTime(WORKTREE_READ_INTERVAL_MS));
    expect(worktreeStatus).toHaveBeenCalledTimes(2);
    expect(within(card("impl")).queryByText("Not on disk")).toBeNull();
  });

  test("a read that runs longer than 10 s is not overlapped; the next read follows it", async () => {
    vi.useFakeTimers();
    const first = deferred<WorktreeStatus>();
    const worktreeStatus = vi
      .fn((id: string) => Promise.resolve(status(id)))
      .mockImplementationOnce(() => first.promise);
    const view = renderPanel({
      members: [withWorktree("impl", { state: "running" })],
      worktreeStatus,
    });
    await settle(() => vi.advanceTimersByTime(WORKTREE_READ_INTERVAL_MS + 1000));
    view.update({ members: [withWorktree("impl", { state: "idle" })] });
    await settle(() => vi.advanceTimersByTime(WORKTREE_READ_INTERVAL_MS));
    expect(worktreeStatus).toHaveBeenCalledTimes(1);
    await settle(() => first.resolve(status("impl", { ahead: 1 })));
    expect(worktreeStatus).toHaveBeenCalledTimes(2);
  });

  test("each member has its own 10 s", async () => {
    const worktreeStatus = vi.fn((id: string) => Promise.resolve(status(id)));
    const view = renderPanel({
      members: [withWorktree("impl"), withWorktree("rev", { state: "running" })],
      worktreeStatus,
    });
    await settle();
    expect(worktreeStatus).toHaveBeenCalledTimes(2);
    vi.useFakeTimers();
    view.update({ members: [withWorktree("impl"), withWorktree("rev", { state: "idle" })] });
    await settle();
    // The read of rev waits for its own 10 s, not for impl.
    expect(worktreeStatus).toHaveBeenCalledTimes(2);
  });
});

describe("Remove", () => {
  test("asks first, and then calls onRemove one time", async () => {
    const onRemove = vi.fn(() => Promise.resolve());
    renderPanel({ onRemove });
    fireEvent.click(within(card("impl")).getByRole("button", { name: "Remove impl" }));
    expect(onRemove).not.toHaveBeenCalled();
    const confirm = screen.getByRole("group", { name: "Remove impl" });
    expect(document.activeElement).toBe(within(confirm).getByRole("button", { name: "Remove" }));
    await settle(() => fireEvent.click(within(confirm).getByRole("button", { name: "Remove" })));
    expect(onRemove.mock.calls).toEqual([["impl"]]);
  });

  test("stays busy after the reply, and the focus goes to the heading when the card goes away", async () => {
    const onRemove = vi.fn(() => Promise.resolve());
    const view = renderPanel({ onRemove });
    fireEvent.click(within(card("impl")).getByRole("button", { name: "Remove impl" }));
    const confirm = within(screen.getByRole("group", { name: "Remove impl" }));
    await settle(() => fireEvent.click(confirm.getByRole("button", { name: "Remove" })));
    const busy = confirm.getByRole("button", { name: "Working…" });
    expect(busy.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(busy);
    expect(onRemove).toHaveBeenCalledTimes(1);
    busy.focus();
    await settle(() =>
      view.update({ members: [HUMAN, member("impl", { removed: true, state: "stopped" })] }),
    );
    expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Room members" }));
  });

  test("Cancel calls nothing and gives the focus back to Remove", async () => {
    const onRemove = vi.fn(() => Promise.resolve());
    renderPanel({ onRemove });
    fireEvent.click(within(card("impl")).getByRole("button", { name: "Remove impl" }));
    await settle(() =>
      fireEvent.click(
        within(screen.getByRole("group", { name: "Remove impl" })).getByRole("button", {
          name: "Cancel",
        }),
      ),
    );
    expect(onRemove).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(
      within(card("impl")).getByRole("button", { name: "Remove impl" }),
    );
  });

  test("a refused remove shows the message of the core", async () => {
    const onRemove = vi.fn(() => Promise.reject(new CoreError("invalid", "not now")));
    renderPanel({ onRemove });
    fireEvent.click(within(card("impl")).getByRole("button", { name: "Remove impl" }));
    await settle(() =>
      fireEvent.click(
        within(screen.getByRole("group", { name: "Remove impl" })).getByRole("button", {
          name: "Remove",
        }),
      ),
    );
    expect(within(card("impl")).getByRole("alert").textContent).toContain("not now");
  });

  test("the human has no Remove", () => {
    renderPanel({ members: [HUMAN] });
    expect(screen.queryByRole("button", { name: /^Remove/ })).toBeNull();
  });
});

describe("Delete worktree", () => {
  const removed = () => withWorktree("old", { removed: true, state: "stopped" });

  test("is not offered for an active member of a room that runs", async () => {
    renderPanel({
      members: [withWorktree("impl")],
      worktreeStatus: (id) => Promise.resolve(status(id)),
    });
    await settle();
    expect(screen.queryByRole("button", { name: /^Delete the worktree/ })).toBeNull();
  });

  test("is offered for a removed member and asks first", async () => {
    const onDeleteWorktree = vi.fn(() => Promise.resolve());
    renderPanel({
      members: [removed()],
      worktreeStatus: (id) => Promise.resolve(status(id)),
      onDeleteWorktree,
    });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Delete the worktree of old" }));
    expect(onDeleteWorktree).not.toHaveBeenCalled();
    const confirm = screen.getByRole("group", { name: "Delete the worktree of old" });
    await settle(() => fireEvent.click(within(confirm).getByRole("button", { name: "Delete" })));
    expect(onDeleteWorktree.mock.calls).toEqual([["old", false]]);
  });

  test("is offered on the card of a closed room", async () => {
    renderPanel({
      room: summary({ state: "closed" }),
      members: [withWorktree("impl", { state: "stopped" })],
      worktreeStatus: (id) => Promise.resolve(status(id)),
    });
    await settle();
    expect(
      within(card("impl")).getByRole("button", { name: "Delete the worktree of impl" }),
    ).toBeTruthy();
  });

  test("a dirty worktree asks a second time and sends force: true", async () => {
    const onDeleteWorktree = vi.fn(() => Promise.resolve());
    renderPanel({
      members: [removed()],
      worktreeStatus: (id) => Promise.resolve(status(id, { dirty: true })),
      onDeleteWorktree,
    });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Delete the worktree of old" }));
    fireEvent.click(
      within(screen.getByRole("group", { name: "Delete the worktree of old" })).getByRole(
        "button",
        { name: "Delete" },
      ),
    );
    expect(onDeleteWorktree).not.toHaveBeenCalled();
    const second = screen.getByRole("group", { name: "Delete the uncommitted changes of old" });
    await settle(() =>
      fireEvent.click(within(second).getByRole("button", { name: "Delete with the changes" })),
    );
    expect(onDeleteWorktree.mock.calls).toEqual([["old", true]]);
  });

  test("Cancel of the second question sends nothing", async () => {
    const onDeleteWorktree = vi.fn(() => Promise.resolve());
    renderPanel({
      members: [removed()],
      worktreeStatus: (id) => Promise.resolve(status(id, { dirty: true })),
      onDeleteWorktree,
    });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Delete the worktree of old" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Cancel" })));
    expect(onDeleteWorktree).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Delete the worktree of old" }),
    );
  });

  test("a refused delete shows the message, and the status is read again", async () => {
    vi.useFakeTimers();
    const worktreeStatus = vi.fn((id: string) => Promise.resolve(status(id)));
    const onDeleteWorktree = vi.fn(() =>
      Promise.reject(new CoreError("invalid", "the worktree has uncommitted changes")),
    );
    renderPanel({ members: [removed()], worktreeStatus, onDeleteWorktree });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Delete the worktree of old" }));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Delete" })));
    expect(screen.getByRole("alert").textContent).toContain("uncommitted changes");
    await settle(() => vi.advanceTimersByTime(WORKTREE_READ_INTERVAL_MS));
    expect(worktreeStatus).toHaveBeenCalledTimes(2);
  });

  test("changes that are not known show, and Delete asks a second time with force", async () => {
    const onDeleteWorktree = vi.fn(() => Promise.resolve());
    renderPanel({
      members: [removed()],
      worktreeStatus: (id) => Promise.resolve(status(id, { dirty: null })),
      onDeleteWorktree,
    });
    await settle();
    expect(screen.getByText(UNKNOWN_CHANGES)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Delete the worktree of old" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(onDeleteWorktree).not.toHaveBeenCalled();
    const second = screen.getByRole("group", { name: "Delete the uncommitted changes of old" });
    expect(second.textContent).toContain("cannot tell");
    await settle(() =>
      fireEvent.click(within(second).getByRole("button", { name: "Delete with the changes" })),
    );
    expect(onDeleteWorktree.mock.calls).toEqual([["old", true]]);
  });

  test("the filters of the repository that the app does not run show", async () => {
    renderPanel({
      members: [withWorktree("impl")],
      worktreeStatus: (id) => Promise.resolve(status(id, { unconvertedFilters: ["crypt"] })),
    });
    await settle();
    expect(
      within(card("impl")).getByText(
        'Files that use the filter "crypt" are not converted in this worktree',
      ),
    ).toBeTruthy();
  });

  test("after a refused delete, the next Delete asks a second time", async () => {
    const onDeleteWorktree = vi.fn((_id: string, force: boolean) =>
      force ? Promise.resolve() : Promise.reject(new CoreError("invalid", "not known")),
    );
    renderPanel({
      members: [removed()],
      worktreeStatus: (id) => Promise.resolve(status(id)),
      onDeleteWorktree,
    });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Delete the worktree of old" }));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Delete" })));
    expect(screen.getByRole("alert").textContent).toContain("not known");
    fireEvent.click(screen.getByRole("button", { name: "Delete the worktree of old" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    const second = screen.getByRole("group", { name: "Delete the uncommitted changes of old" });
    await settle(() =>
      fireEvent.click(within(second).getByRole("button", { name: "Delete with the changes" })),
    );
    expect(onDeleteWorktree.mock.calls).toEqual([
      ["old", false],
      ["old", true],
    ]);
  });

  test("a worktree that is not on disk has no Delete worktree", async () => {
    renderPanel({
      members: [removed()],
      worktreeStatus: (id) => Promise.resolve(status(id, { exists: false, dirty: null })),
    });
    await settle();
    expect(screen.getByText("Not on disk")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /^Delete the worktree/ })).toBeNull();
  });
});

describe("Add agent", () => {
  async function openAdd(change: Partial<PanelProps> = {}) {
    const view = renderPanel(change);
    fireEvent.click(screen.getByRole("button", { name: "Add agent" }));
    await settle();
    const form = screen.getByRole("dialog", { name: "Add agent" });
    return { ...view, form: within(form) };
  }

  test("sends a NewMember with the catch-up choice", async () => {
    const onAddAgent = vi.fn(() => Promise.resolve());
    const { form } = await openAdd({ onAddAgent });
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "tester" } });
    fireEvent.change(form.getByLabelText("Count of messages"), { target: { value: "7" } });
    // Issue #428 (review of PR #430): the typed description reaches the core.
    fireEvent.change(form.getByLabelText("About this agent"), {
      target: { value: "Writes the tests." },
    });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(onAddAgent).toHaveBeenCalledTimes(1);
    expect(onAddAgent.mock.calls[0]).toEqual([
      {
        agent: {
          name: "tester",
          role: "",
          about: "Writes the tests.",
          provider: "provider-a",
          model: null,
          effort: null,
          prompt: "",
          isModerator: false,
          worktree: false,
          // M3: the built-in defaults, because the panel has no defaults
          // (docs/design-m3.md, section 12). Never Full auto.
          permissionPreset: "edit_worktree",
          contextPolicy: "compact",
          compactThreshold: 75,
        },
        catchUp: { kind: "last_messages", count: 7 },
        adopt: null,
      },
    ]);
    // The form closes after the add.
    expect(screen.queryByRole("dialog", { name: "Add agent" })).toBeNull();
  });

  test("Moderator summary is disabled with no moderator", async () => {
    const { form } = await openAdd({ room: summary({ hasModerator: false }) });
    const choice = form.getByLabelText("A summary from the moderator") as HTMLInputElement;
    expect(choice.disabled).toBe(true);
  });

  test("Moderator summary goes with count 0 when the room has a moderator", async () => {
    const onAddAgent = vi.fn((_member: NewMember) => Promise.resolve());
    const { form } = await openAdd({ room: summary({ hasModerator: true }), onAddAgent });
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "tester" } });
    fireEvent.click(form.getByLabelText("A summary from the moderator"));
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(onAddAgent.mock.calls[0]?.[0]).toMatchObject({
      catchUp: { kind: "moderator_summary", count: 0 },
    });
  });

  test("an empty or out-of-range count blocks the add", async () => {
    const onAddAgent = vi.fn(() => Promise.resolve());
    const { form } = await openAdd({ onAddAgent });
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "tester" } });
    fireEvent.change(form.getByLabelText("Count of messages"), { target: { value: "" } });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    fireEvent.change(form.getByLabelText("Count of messages"), { target: { value: "51" } });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(onAddAgent).not.toHaveBeenCalled();
    expect(form.getByText("Enter a count from 1 to 50.")).toBeTruthy();
  });

  test("the name of a removed member is taken", async () => {
    const onAddAgent = vi.fn(() => Promise.resolve());
    const { form } = await openAdd({
      members: [HUMAN, member("impl"), member("old", { removed: true })],
      onAddAgent,
    });
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "old" } });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(onAddAgent).not.toHaveBeenCalled();
    expect(form.getByText('Another agent has the name "old".')).toBeTruthy();
  });

  test("a refused add shows the message of the core and keeps the form", async () => {
    const onAddAgent = vi.fn(() => Promise.reject(new CoreError("invalid", "no worktree")));
    const { form } = await openAdd({ onAddAgent });
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "tester" } });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(form.getByRole("alert").textContent).toContain("no worktree");
  });

  test("Cancel closes the form and gives the focus back to Add agent", async () => {
    const { form } = await openAdd();
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Cancel" })));
    expect(screen.queryByRole("dialog", { name: "Add agent" })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Add agent" }));
  });

  test("a room with 12 active agents blocks the add", async () => {
    const onAddAgent = vi.fn(() => Promise.resolve());
    const agents = Array.from({ length: 12 }, (_, index) => member(`a${index}`));
    const { form } = await openAdd({ members: [HUMAN, ...agents], onAddAgent });
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "tester" } });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(onAddAgent).not.toHaveBeenCalled();
    expect(form.getByText(/A room has at most 12 agents/)).toBeTruthy();
  });

  test("an open form closes when the room closes", async () => {
    const { update } = await openAdd();
    update({ room: summary({ state: "closed" }) });
    expect(screen.queryByRole("dialog", { name: "Add agent" })).toBeNull();
  });

  test("a closed room has no Add agent", () => {
    renderPanel({ room: summary({ state: "closed" }) });
    expect(screen.queryByRole("button", { name: "Add agent" })).toBeNull();
  });
});

describe("Save as template", () => {
  test("starts with the room name and asks to replace a template that exists", async () => {
    const onSaveTemplate = vi.fn(() => Promise.resolve());
    renderPanel({ onSaveTemplate, templateNames: ["review LOOP"] });
    fireEvent.click(screen.getByRole("button", { name: "Save as template" }));
    const dialog = screen.getByRole("dialog", { name: "Save as template" });
    expect((within(dialog).getByLabelText("Template name") as HTMLInputElement).value).toBe(
      "Review loop",
    );
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(onSaveTemplate).not.toHaveBeenCalled();
    const confirm = screen.getByRole("group", { name: "Replace the template" });
    await act(async () => {
      fireEvent.click(within(confirm).getByRole("button", { name: "Replace" }));
    });
    expect(onSaveTemplate.mock.calls).toEqual([["Review loop", true]]);
    expect(screen.queryByRole("dialog", { name: "Save as template" })).toBeNull();
  });

  test("a new name saves with replace false", async () => {
    const onSaveTemplate = vi.fn(() => Promise.resolve());
    renderPanel({ onSaveTemplate, templateNames: ["Other"] });
    fireEvent.click(screen.getByRole("button", { name: "Save as template" }));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(onSaveTemplate.mock.calls).toEqual([["Review loop", false]]);
  });
});
