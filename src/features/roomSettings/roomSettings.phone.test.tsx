// The room settings, the switch "Full auto for every agent" and the room
// actions on the phone (phone issue 3.3): no Export (the save panel is at
// the computer), and each write holds the page of the room with its reason.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { deferred, HUMAN, member, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { FULL_AUTO_REASON, FullAutoSwitch } from "./FullAutoSwitch";
import { type PageGuard, PageGuardContext } from "./Modal";
import { PAGE_WRITE_LATE_TEXT, PAGE_WRITE_LIMIT_MS } from "./pageWrite";
import { DELETE_ROOM_REASON, RoomActions } from "./RoomActions";
import { ROOM_SETTINGS_REASON, RoomSettings } from "./RoomSettings";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  const phone = await import("../../phone/core/platform");
  return { ...real, platform: phone.platform };
});

failOnConsoleErrors();
afterEach(() => cleanup());

function recordingGuard() {
  const holds: string[] = [];
  const guard: PageGuard = {
    hold(reason) {
      holds.push(reason);
      return () => holds.splice(holds.indexOf(reason), 1);
    },
  };
  return { guard, holds };
}

test("Export does not show; Delete room of a closed room does, and holds the page", async () => {
  const { guard, holds } = recordingGuard();
  const removal = deferred<void>();
  const { rerender } = render(
    <PageGuardContext.Provider value={guard}>
      <RoomActions
        room={summary({ state: "running" })}
        members={[HUMAN, member("impl")]}
        onExport={() => Promise.resolve(null)}
        onDelete={() => removal.promise}
      />
    </PageGuardContext.Provider>,
  );
  await settle();
  expect(screen.queryByRole("button", { name: "Export" })).toBeNull();
  expect(screen.queryByRole("group", { name: "Room actions" })).toBeNull();
  rerender(
    <PageGuardContext.Provider value={guard}>
      <RoomActions
        room={summary({ state: "closed" })}
        members={[HUMAN, member("impl")]}
        onExport={() => Promise.resolve(null)}
        onDelete={() => removal.promise}
      />
    </PageGuardContext.Provider>,
  );
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Delete room" })));
  const dialog = screen.getByRole("dialog", { name: "Delete the room" });
  await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Delete room" })));
  expect(holds).toEqual([DELETE_ROOM_REASON]);
  await settle(() => removal.resolve());
  expect(holds).toEqual([]);
});

test("Save of the room settings holds the page of the room", async () => {
  const { guard, holds } = recordingGuard();
  const save = deferred<void>();
  render(
    <PageGuardContext.Provider value={guard}>
      <RoomSettings room={summary()} onSave={() => save.promise} onClose={() => undefined} />
    </PageGuardContext.Provider>,
  );
  await settle();
  fireEvent.change(screen.getByLabelText("Brief"), { target: { value: "A new brief." } });
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
  expect(holds).toEqual([ROOM_SETTINGS_REASON]);
  await settle(() => save.resolve());
  expect(holds).toEqual([]);
});

test("the switch holds the page while it changes, with the confirmation as on the desktop", async () => {
  const { guard, holds } = recordingGuard();
  const change = deferred<void>();
  render(
    <PageGuardContext.Provider value={guard}>
      <FullAutoSwitch on={false} agentNames={["impl"]} onChange={() => change.promise} />
    </PageGuardContext.Provider>,
  );
  await settle(() =>
    fireEvent.click(screen.getByRole("checkbox", { name: "Full auto for every agent" })),
  );
  const dialog = screen.getByRole("dialog", { name: "Turn on Full auto for every agent?" });
  expect(within(dialog).getByText("impl")).toBeTruthy();
  expect(within(dialog).getByText(/The moderator stays on Ask/)).toBeTruthy();
  await settle(() =>
    fireEvent.click(within(dialog).getByRole("button", { name: "Turn on Full auto" })),
  );
  expect(holds).toEqual([FULL_AUTO_REASON]);
  await settle(() => change.resolve());
  expect(holds).toEqual([]);
});

test("after the limit, Turn on Full auto stays off and Cancel closes the question", async () => {
  // Review of PR #608, P3 7 (mutation X10).
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const change = deferred<void>();
  const onChange = vi.fn(() => change.promise);
  render(<FullAutoSwitch on={false} agentNames={["impl"]} onChange={onChange} />);
  await settle(() =>
    fireEvent.click(screen.getByRole("checkbox", { name: "Full auto for every agent" })),
  );
  const dialog = screen.getByRole("dialog", { name: "Turn on Full auto for every agent?" });
  await settle(() =>
    fireEvent.click(within(dialog).getByRole("button", { name: "Turn on Full auto" })),
  );
  const confirm = within(dialog).getAllByRole("button")[0] as HTMLButtonElement;
  const cancel = within(dialog).getByRole("button", { name: "Cancel" }) as HTMLButtonElement;
  expect(cancel.disabled).toBe(true);
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  expect(within(dialog).getByText(PAGE_WRITE_LATE_TEXT)).toBeTruthy();
  expect(confirm.disabled).toBe(true);
  expect(cancel.disabled).toBe(false);
  await settle(() => fireEvent.click(cancel));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(onChange).toHaveBeenCalledTimes(1);
  await settle(() => change.resolve());
  vi.useRealTimers();
});
