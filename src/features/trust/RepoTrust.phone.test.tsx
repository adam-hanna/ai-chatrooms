// The trust of a repository on the phone (phone issue 3.3; review of PR
// #608, P2-A, mutation X17): the change holds the page for at most 30 s.
// After the limit, Cancel of the question closes it, and Trust stays off.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import type { RepoTrustInfo } from "../../bindings/RepoTrustInfo";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { type PageGuard, PageGuardContext } from "../roomSettings/Modal";
import { PAGE_WRITE_LATE_TEXT, PAGE_WRITE_LIMIT_MS } from "../roomSettings/pageWrite";
import { RepoTrustPanel, TRUST_LABEL, TRUST_REASON, TrustQuestion } from "./RepoTrust";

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

const PATH = "/work/repo";

function info(trusted: boolean): RepoTrustInfo {
  return { path: PATH, root: PATH, trusted, settings: [], instructions: [] };
}

test("a change of the trust holds the page with its reason, for at most 30 s", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const holds: string[] = [];
  const guard: PageGuard = {
    hold(reason) {
      holds.push(reason);
      return () => holds.splice(holds.indexOf(reason), 1);
    },
  };
  const change = deferred<RepoTrustInfo>();
  const api = {
    getRepoTrust: () => Promise.resolve(info(false)),
    setRepoTrust: vi.fn(() => change.promise),
  };
  render(
    <PageGuardContext.Provider value={guard}>
      <RepoTrustPanel path={PATH} api={api} existing={true} />
    </PageGuardContext.Provider>,
  );
  await settle();
  await settle(() => fireEvent.click(screen.getByRole("checkbox", { name: TRUST_LABEL })));
  const question = screen.getByRole("dialog", { name: "Trust the settings of this repository?" });
  await settle(() => fireEvent.click(within(question).getByRole("button", { name: "Trust" })));
  expect(api.setRepoTrust).toHaveBeenCalledTimes(1);
  expect(holds).toEqual([TRUST_REASON]);
  const cancel = within(question).getByRole("button", { name: "Cancel" });
  expect(cancel.getAttribute("aria-disabled")).toBe("true");
  act(() => {
    vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS);
  });
  expect(holds).toEqual([]);
  expect(within(question).getByText(PAGE_WRITE_LATE_TEXT)).toBeTruthy();
  // Trust stays off: no second change.
  const trust = within(question).getByRole("button", { name: "Saving…" });
  expect(trust.getAttribute("aria-disabled")).toBe("true");
  await settle(() => fireEvent.click(trust));
  expect(api.setRepoTrust).toHaveBeenCalledTimes(1);
  // Cancel closes the question.
  expect(cancel.getAttribute("aria-disabled")).toBe("false");
  await settle(() => fireEvent.click(cancel));
  expect(screen.queryByRole("dialog")).toBeNull();
  await settle(() => change.resolve(info(true)));
});

// V12: the question itself refuses Trust after the limit (the panel also has
// its own guard of a running change).
test("the question: after the limit, Trust stays off and Cancel works", async () => {
  const onTrust = vi.fn();
  const onClose = vi.fn();
  render(
    <TrustQuestion
      root={PATH}
      busy={false}
      late={true}
      returnFocus={[]}
      onTrust={onTrust}
      onClose={onClose}
    />,
  );
  const question = screen.getByRole("dialog", { name: "Trust the settings of this repository?" });
  expect(within(question).getByText(PAGE_WRITE_LATE_TEXT)).toBeTruthy();
  const trust = within(question).getByRole("button", { name: "Saving…" });
  expect(trust.getAttribute("aria-disabled")).toBe("true");
  await settle(() => fireEvent.click(trust));
  expect(onTrust).not.toHaveBeenCalled();
  await settle(() => fireEvent.click(within(question).getByRole("button", { name: "Cancel" })));
  expect(onClose).toHaveBeenCalledTimes(1);
});
