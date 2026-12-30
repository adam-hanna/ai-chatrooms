// The inline questions of the card on the phone (review of PR #608, P1-B):
// after the time limit of the write, Cancel works again, and the confirm
// button stays off, so that no second write goes.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { deferred, member } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { PAGE_WRITE_LATE_TEXT, PAGE_WRITE_LIMIT_MS } from "../roomSettings/pageWrite";
import { RemoveControl } from "./MemberActions";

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
