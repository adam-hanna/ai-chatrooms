// The room actions: Export and Delete room (docs/design-m4.md, sections 8.2,
// 8.3 and 14.3).

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { ExportFormat } from "../../bindings/ExportFormat";
import type { ExportReceipt } from "../../bindings/ExportReceipt";
import type { RoomState } from "../../bindings/RoomState";
import { CoreError } from "../../core/errors";
import { EXPORT_WARNING } from "../../core/exportWarning";
import { deferred, HUMAN, member, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  DELETE_COPIES_TEXT,
  DELETE_LIMITS,
  DELETING_TEXT,
  RoomActions,
  type RoomActionsProps,
  worktreePaths,
} from "./RoomActions";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const MEMBERS = [
  HUMAN,
  member("impl", { worktreePath: "/repo/.aichatrooms/worktrees/impl" }),
  member("rev", { worktreePath: null }),
  member("gone", { removed: true, worktreePath: "/repo/.aichatrooms/worktrees/gone" }),
];

function renderActions(state: RoomState, change: Partial<RoomActionsProps> = {}) {
  const props: RoomActionsProps = {
    room: summary({ state, name: "Review loop" }),
    members: MEMBERS,
    onExport: vi.fn<(format: ExportFormat) => Promise<ExportReceipt | null>>(() =>
      Promise.resolve({ path: "/exports/review-loop-2026-12-14.md", bytes: 120 }),
    ),
    onDelete: vi.fn(() => Promise.resolve()),
    ...change,
  };
  const view = render(
    <div>
      <button type="button">Before</button>
      <RoomActions {...props} />
    </div>,
  );
  return {
    props,
    setState: (next: RoomState) =>
      view.rerender(
        <div>
          <button type="button">Before</button>
          <RoomActions {...props} room={summary({ state: next, name: "Review loop" })} />
        </div>,
      ),
  };
}

function dialog(): HTMLElement {
  return screen.getByRole("dialog");
}

describe("the buttons for each room state", () => {
  test.each<RoomState>(["running", "paused"])("a %s room has Export and no Delete", (state) => {
    renderActions(state);
    const group = screen.getByRole("group", { name: "Room actions" });
    expect(within(group).getByRole("button", { name: "Export" })).toBeTruthy();
    expect(within(group).queryByRole("button", { name: "Delete room" })).toBeNull();
  });

  test("a closed room has Export and Delete room", () => {
    renderActions("closed");
    expect(screen.getByRole("button", { name: "Export" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Delete room" })).toBeTruthy();
  });
});

describe("Export", () => {
  test("the warning shows before the core opens the save panel", async () => {
    const { props } = renderActions("running");
    fireEvent.click(screen.getByRole("button", { name: "Export" }));
    const box = dialog();
    expect(box.getAttribute("aria-modal")).toBe("true");
    expect(within(box).getByText(EXPORT_WARNING)).toBeTruthy();
    expect(box.getAttribute("aria-describedby")).toBe(within(box).getByText(EXPORT_WARNING).id);
    // No call before the user confirms.
    expect(props.onExport).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(within(box).getByRole("button", { name: "Export…" }));
    fireEvent.click(within(box).getByLabelText("JSON"));
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Export…" })));
    expect(props.onExport).toHaveBeenCalledWith("json");
    expect(screen.queryByRole("dialog")).toBeNull();
    const status = screen.getByRole("status");
    expect(status.textContent).toBe("The room was exported to /exports/review-loop-2026-12-14.md.");
    expect(within(status).getByText("/exports/review-loop-2026-12-14.md").tagName).toBe("BDI");
  });

  test("Markdown is the default format", async () => {
    const { props } = renderActions("running");
    fireEvent.click(screen.getByRole("button", { name: "Export" }));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Export…" })));
    expect(props.onExport).toHaveBeenCalledWith("markdown");
  });

  test("a cancelled save panel shows no error and no receipt", async () => {
    renderActions("running", { onExport: () => Promise.resolve(null) });
    fireEvent.click(screen.getByRole("button", { name: "Export" }));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Export…" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("status")).toBeNull();
    // The focus goes back to Export.
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Export" }));
  });

  test("Cancel and Escape close the warning with no call", () => {
    const { props } = renderActions("running");
    fireEvent.click(screen.getByRole("button", { name: "Export" }));
    fireEvent.click(within(dialog()).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Export" }));
    fireEvent.keyDown(dialog(), { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(props.onExport).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Export" }));
  });

  test("while the export runs, a second click does nothing; an error shows in the dialog", async () => {
    const call = deferred<ExportReceipt | null>();
    const onExport = vi.fn(() => call.promise);
    renderActions("running", { onExport });
    fireEvent.click(screen.getByRole("button", { name: "Export" }));
    const button = within(dialog()).getByRole("button", { name: "Export…" });
    fireEvent.click(button);
    await settle();
    expect(button.textContent).toBe("Exporting…");
    expect(button.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(button);
    // Escape does not close a dialog that waits.
    fireEvent.keyDown(dialog(), { key: "Escape" });
    expect(onExport).toHaveBeenCalledTimes(1);
    await settle(() => call.reject(new CoreError("io", "The disk is full.")));
    expect(within(dialog()).getByRole("alert").textContent).toContain("The disk is full.");
    expect(button.textContent).toBe("Export…");
  });
});

describe("Delete room", () => {
  test("the confirmation lists the worktrees that stay, and promises no more than 8.3", () => {
    renderActions("closed");
    fireEvent.click(screen.getByRole("button", { name: "Delete room" }));
    const box = dialog();
    expect(box.textContent).toContain(
      'Delete the room "Review loop"? The app removes its messages, transcripts and approvals.',
    );
    // design-updater 8.3: the copies go first.
    expect(box.textContent).toContain(DELETE_COPIES_TEXT);
    const list = within(box).getByRole("list", { name: "Worktrees that stay on disk" });
    expect(
      within(list)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual(["/repo/.aichatrooms/worktrees/impl", "/repo/.aichatrooms/worktrees/gone"]);
    for (const item of within(list).getAllByRole("listitem")) {
      expect(item.querySelector("bdi")?.getAttribute("dir")).toBe("ltr");
    }
    const limits = within(box).getByRole("list", { name: "What the delete does not remove" });
    expect(
      within(limits)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual([...DELETE_LIMITS]);
    // The focus starts on Cancel: a second Enter cannot delete.
    expect(document.activeElement).toBe(within(box).getByRole("button", { name: "Cancel" }));
  });

  test("a room with no worktree says so", () => {
    renderActions("closed", { members: [HUMAN, member("impl", { worktreePath: null })] });
    fireEvent.click(screen.getByRole("button", { name: "Delete room" }));
    expect(within(dialog()).getByText("No agent of this room has a worktree.")).toBeTruthy();
  });

  test("the delete is busy until it ends, and a second click does nothing", async () => {
    const call = deferred<void>();
    const onDelete = vi.fn(() => call.promise);
    renderActions("closed", { onDelete });
    fireEvent.click(screen.getByRole("button", { name: "Delete room" }));
    const confirm = within(dialog()).getByRole("button", { name: "Delete room" });
    fireEvent.click(confirm);
    await settle();
    expect(confirm.textContent).toBe("Deleting…");
    expect(confirm.getAttribute("aria-disabled")).toBe("true");
    // Cancel stays focusable while busy, and does nothing.
    const cancel = within(dialog()).getByRole("button", { name: "Cancel" });
    expect(cancel.getAttribute("aria-disabled")).toBe("true");
    expect(cancel).toHaveProperty("disabled", false);
    fireEvent.click(cancel);
    expect(within(dialog()).getByText(DELETING_TEXT)).toBeTruthy();
    fireEvent.click(confirm);
    fireEvent.keyDown(dialog(), { key: "Escape" });
    expect(onDelete).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("dialog")).toBeTruthy();
    await settle(() => call.resolve());
    expect(within(dialog()).getByText("The room was deleted.")).toBeTruthy();
  });

  test("an error of the core shows in the dialog, and the user can try again", async () => {
    let calls = 0;
    const onDelete = vi.fn(() => {
      calls += 1;
      return calls === 1
        ? Promise.reject(new CoreError("invalid", "The room is not closed."))
        : Promise.resolve();
    });
    renderActions("closed", { onDelete });
    fireEvent.click(screen.getByRole("button", { name: "Delete room" }));
    const confirm = within(dialog()).getByRole("button", { name: "Delete room" });
    await settle(() => fireEvent.click(confirm));
    expect(within(dialog()).getByRole("alert").textContent).toContain("The room is not closed.");
    await settle(() => fireEvent.click(confirm));
    expect(onDelete).toHaveBeenCalledTimes(2);
  });

  test("a reopen during the delete keeps the dialog, and shows the error of the core", async () => {
    const call = deferred<void>();
    const { setState } = renderActions("closed", { onDelete: () => call.promise });
    fireEvent.click(screen.getByRole("button", { name: "Delete room" }));
    await settle(() =>
      fireEvent.click(within(dialog()).getByRole("button", { name: "Delete room" })),
    );
    setState("running");
    expect(screen.getByRole("dialog")).toBeTruthy();
    await settle(() => call.reject(new CoreError("invalid", "The room is not closed.")));
    expect(within(dialog()).getByRole("alert").textContent).toContain("The room is not closed.");
    // The room is not closed: no second try from this dialog.
    expect(within(dialog()).queryByRole("button", { name: "Delete room" })).toBeNull();
    fireEvent.click(within(dialog()).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("a reopen closes the question, and the room has no Delete then", () => {
    const { setState } = renderActions("closed");
    fireEvent.click(screen.getByRole("button", { name: "Delete room" }));
    setState("running");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("button", { name: "Delete room" })).toBeNull();
  });

  test("Tab and Shift+Tab stay in the dialog", () => {
    renderActions("closed");
    fireEvent.click(screen.getByRole("button", { name: "Delete room" }));
    const box = dialog();
    const confirm = within(box).getByRole("button", { name: "Delete room" });
    const cancel = within(box).getByRole("button", { name: "Cancel" });
    // Cancel is the last control: Tab goes to the first.
    fireEvent.keyDown(cancel, { key: "Tab" });
    expect(document.activeElement).toBe(confirm);
    fireEvent.keyDown(confirm, { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(cancel);
    act(() => cancel.focus());
    fireEvent.click(cancel);
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Delete room" }));
  });
});

describe("the modal", () => {
  test("the page behind the dialog is inert while it is open", () => {
    const { container } = render(<p>Page</p>);
    renderActions("closed");
    fireEvent.click(screen.getByRole("button", { name: "Delete room" }));
    const host = dialog().closest(".room-actions-host");
    expect(host?.parentElement).toBe(document.body);
    for (const child of document.body.children) {
      expect(child.hasAttribute("inert")).toBe(child !== host);
    }
    expect(container.hasAttribute("inert")).toBe(true);
    fireEvent.click(within(dialog()).getByRole("button", { name: "Cancel" }));
    for (const child of document.body.children) {
      expect(child.hasAttribute("inert")).toBe(false);
    }
  });

  test("a press on the dark layer does not move the focus", () => {
    renderActions("running");
    fireEvent.click(screen.getByRole("button", { name: "Export" }));
    const layer = dialog().parentElement;
    if (layer === null) throw new Error("no layer");
    // `fireEvent` returns false when the handler prevented the default.
    expect(fireEvent.mouseDown(layer)).toBe(false);
    expect(fireEvent.mouseDown(within(dialog()).getByLabelText("JSON"))).toBe(true);
  });

  test("focus that falls to the page goes back into the dialog", () => {
    renderActions("closed");
    fireEvent.click(screen.getByRole("button", { name: "Delete room" }));
    const cancel = within(dialog()).getByRole("button", { name: "Cancel" });
    expect(document.activeElement).toBe(cancel);
    vi.useFakeTimers();
    try {
      act(() => cancel.blur());
      expect(document.activeElement).toBe(document.body);
      act(() => vi.runOnlyPendingTimers());
    } finally {
      vi.useRealTimers();
    }
    expect(document.activeElement).toBe(cancel);
  });

  test("a path with a direction character shows the character as a code", () => {
    renderActions("closed", {
      members: [member("impl", { worktreePath: "/w/a\u202etxt.exe" })],
    });
    fireEvent.click(screen.getByRole("button", { name: "Delete room" }));
    expect(within(dialog()).getByText("/w/a[U+202E]txt.exe").tagName).toBe("BDI");
  });
});

test("worktreePaths gives each path one time, in the order of the members", () => {
  expect(
    worktreePaths([
      member("a", { worktreePath: "/w/a" }),
      member("b", { worktreePath: "" }),
      member("c", { worktreePath: "/w/a" }),
      member("d", { worktreePath: "/w/d" }),
    ]),
  ).toEqual(["/w/a", "/w/d"]);
});
