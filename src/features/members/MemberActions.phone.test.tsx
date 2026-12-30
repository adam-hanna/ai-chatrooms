// The inline questions of the card on the phone (review of PR #608, P1-B):
// after the time limit of the write, Cancel works again, and the confirm
// button stays off, so that no second write goes. The end of a write that
// the user left closes nothing and moves no focus (P1-C).

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import type { CapabilityView } from "../../bindings/CapabilityView";
import { CoreError } from "../../core/errors";
import { deferred, member } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  type LateFailure,
  LateFailureContext,
  PAGE_WRITE_LATE_TEXT,
  PAGE_WRITE_LIMIT_MS,
} from "../roomSettings/pageWrite";
import { ContextActionsPart } from "./ContextControls";
import { DeleteWorktreeControl, RemoveControl } from "./MemberActions";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  const phone = await import("../../phone/core/platform");
  return { ...real, platform: phone.platform };
});

failOnConsoleErrors();
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

test("Remove: after the limit, Cancel works and the confirm button stays off", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const removal = deferred<void>();
  const onRemove = vi.fn(() => removal.promise);
  render(
    <RemoveControl member={member("impl")} onRemove={onRemove} onFocusLost={() => undefined} />,
  );
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Remove impl" })));
  const question = screen.getByRole("group", { name: "Remove impl" });
  await settle(() => fireEvent.click(within(question).getByRole("button", { name: "Remove" })));
  const cancel = within(question).getByRole("button", { name: "Cancel" }) as HTMLButtonElement;
  expect(cancel.disabled).toBe(true);
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  expect(screen.getByText(PAGE_WRITE_LATE_TEXT)).toBeTruthy();
  const confirm = within(question).getByRole("button", { name: "Working…" });
  expect(confirm.getAttribute("aria-disabled")).toBe("true");
  await settle(() => fireEvent.click(confirm));
  expect(onRemove).toHaveBeenCalledTimes(1);
  expect(cancel.disabled).toBe(false);
  await settle(() => fireEvent.click(cancel));
  expect(screen.queryByRole("group", { name: "Remove impl" })).toBeNull();
  await settle(() => removal.resolve());
});

// Review of PR #608, P1-C: after the user left a question after the limit,
// the end of its write does not close the question that the user opened
// again, and does not move the focus.
test("Remove: a late failure keeps the question that the user opened again, and the focus", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const removal = deferred<void>();
  render(
    <>
      <RemoveControl
        member={member("impl")}
        onRemove={() => removal.promise}
        onFocusLost={() => undefined}
      />
      <input aria-label="Elsewhere" />
    </>,
  );
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Remove impl" })));
  let question = screen.getByRole("group", { name: "Remove impl" });
  await settle(() => fireEvent.click(within(question).getByRole("button", { name: "Remove" })));
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  await settle(() => fireEvent.click(within(question).getByRole("button", { name: "Cancel" })));
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Remove impl" })));
  question = screen.getByRole("group", { name: "Remove impl" });
  const elsewhere = screen.getByRole("textbox", { name: "Elsewhere" });
  act(() => elsewhere.focus());
  await settle(() => removal.reject(new CoreError("io", "the disk is full")));
  expect(screen.getByRole("group", { name: "Remove impl" })).toBe(question);
  expect(document.activeElement).toBe(elsewhere);
  expect(screen.getByRole("alert").textContent).toContain("the disk is full");
});

test("Delete worktree: a late answer keeps the question that the user opened again, and the focus", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const removal = deferred<void>();
  const onDone = vi.fn();
  render(
    <>
      <DeleteWorktreeControl
        member={member("impl")}
        read={undefined}
        onDeleteWorktree={() => removal.promise}
        onDone={onDone}
      />
      <input aria-label="Elsewhere" />
    </>,
  );
  const open = () =>
    fireEvent.click(screen.getByRole("button", { name: "Delete the worktree of impl" }));
  await settle(open);
  let question = screen.getByRole("group", { name: "Delete the worktree of impl" });
  await settle(() => fireEvent.click(within(question).getByRole("button", { name: "Delete" })));
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  await settle(() => fireEvent.click(within(question).getByRole("button", { name: "Cancel" })));
  await settle(open);
  question = screen.getByRole("group", { name: "Delete the worktree of impl" });
  const elsewhere = screen.getByRole("textbox", { name: "Elsewhere" });
  act(() => elsewhere.focus());
  await settle(() => removal.resolve());
  expect(screen.getByRole("group", { name: "Delete the worktree of impl" })).toBe(question);
  expect(document.activeElement).toBe(elsewhere);
  // The status of the worktree is read again.
  expect(onDone).toHaveBeenCalledWith(member("impl").id);
  // A new write starts clean: its end closes its question again.
  vi.useRealTimers();
  await settle(() => fireEvent.click(within(question).getByRole("button", { name: "Delete" })));
  expect(screen.queryByRole("group", { name: "Delete the worktree of impl" })).toBeNull();
});

const ALL_ON: CapabilityView = {
  compact: true,
  compactKeep: true,
  setModelLive: true,
  contextUsage: true,
  permissionRequests: true,
  listSessions: true,
  interrupt: true,
  steer: false,
};

// V11: after the limit, Compact stays off and the keep text stays locked.
test("Compact: after the limit, Compact stays off; a late end keeps a dialog opened again", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const compact = deferred<void>();
  const onCompact = vi.fn(() => compact.promise);
  render(
    <ContextActionsPart
      member={member("impl")}
      capabilities={ALL_ON}
      roomClosed={false}
      onCompact={onCompact}
    />,
  );
  const openCompact = () =>
    fireEvent.click(screen.getByRole("button", { name: "Compact the context of impl" }));
  await settle(openCompact);
  let dialog = screen.getByRole("form", { name: "Compact the context of impl" });
  await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Compact" })));
  expect(onCompact).toHaveBeenCalledTimes(1);
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  expect(screen.getByText(PAGE_WRITE_LATE_TEXT)).toBeTruthy();
  const button = within(dialog).getByRole("button", { name: "Working…" });
  expect(button.getAttribute("aria-disabled")).toBe("true");
  expect(
    (within(dialog).getByLabelText("What to keep (optional)") as HTMLTextAreaElement).readOnly,
  ).toBe(true);
  // Cancel works after the limit.
  await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })));
  expect(screen.queryByRole("form", { name: "Compact the context of impl" })).toBeNull();
  await settle(openCompact);
  dialog = screen.getByRole("form", { name: "Compact the context of impl" });
  await settle(() => compact.resolve());
  expect(screen.getByRole("form", { name: "Compact the context of impl" })).toBe(dialog);
  expect(onCompact).toHaveBeenCalledTimes(1);
});

// Review of PR #608, P3: a late failure of a Remove that the user left does
// not contradict a later Remove that succeeded (the agent is gone). The
// context applies the rule of the shell: a failure of a write that started
// before the last success of the item gives no notice.
test("Remove: no 'not removed' notice after a later Remove of the same agent succeeded", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const first = deferred<void>();
  const calls = [() => first.promise, () => Promise.resolve()];
  const onRemove = vi.fn(() => calls.shift()?.() ?? Promise.resolve());
  const notices: LateFailure[] = [];
  const successes = new Map<string, number>();
  const context = {
    report(failure: LateFailure) {
      if ((failure.started ?? 0) < (successes.get(failure.key) ?? 0)) return;
      notices.push(failure);
    },
    clear: () => undefined,
    succeeded(key: string, started: number) {
      successes.set(key, started);
    },
  };
  const view = (shown: "first" | "second" | "none") => (
    <LateFailureContext.Provider value={context}>
      {shown !== "none" && (
        <RemoveControl
          key={shown}
          member={member("impl")}
          onRemove={onRemove}
          onFocusLost={() => undefined}
        />
      )}
    </LateFailureContext.Provider>
  );
  const { rerender } = render(view("first"));
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Remove impl" })));
  await settle(() =>
    fireEvent.click(
      within(screen.getByRole("group", { name: "Remove impl" })).getByRole("button", {
        name: "Remove",
      }),
    ),
  );
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  // The user leaves the card, and comes back to a new card.
  rerender(view("none"));
  rerender(view("second"));
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Remove impl" })));
  await settle(() =>
    fireEvent.click(
      within(screen.getByRole("group", { name: "Remove impl" })).getByRole("button", {
        name: "Remove",
      }),
    ),
  );
  expect(onRemove).toHaveBeenCalledTimes(2);
  expect(successes.get("member-remove:impl")).toBeGreaterThan(0);
  // The agent is gone; the first Remove fails after that.
  rerender(view("none"));
  await settle(() => first.reject(new CoreError("not_found", "the member does not exist")));
  expect(notices).toEqual([]);
});
