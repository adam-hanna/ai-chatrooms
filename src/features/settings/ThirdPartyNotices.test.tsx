// The button "Third-party notices" and its dialog (#605).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { CoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { ThirdPartyNotices } from "./ThirdPartyNotices";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const TEXT = "Third-party notices of AI Chatrooms 1.2.3\n\nreact 19.0.0\n  Licence: MIT";

test("the button opens a dialog with the text of the core, and Close closes it", async () => {
  const reply = deferred<string>();
  const load = vi.fn(() => reply.promise);
  render(<ThirdPartyNotices load={load} />);
  const button = screen.getByRole("button", { name: "Third-party notices" });
  await settle(() => fireEvent.click(button));
  expect(load).toHaveBeenCalledTimes(1);
  const dialog = screen.getByRole("dialog", { name: "Third-party notices" });
  expect(within(dialog).getByText("Reading the notices…")).toBeTruthy();

  await settle(() => reply.resolve(TEXT));
  const shown = within(dialog).getByLabelText("Notices");
  expect(shown.textContent).toBe(TEXT);
  expect(within(dialog).queryByText("Reading the notices…")).toBeNull();

  await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Close" })));
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("a failed read shows the error of the core in the dialog", async () => {
  const load = vi.fn(() =>
    Promise.reject(
      new CoreError(
        "not_found",
        "this build has no file with the third-party notices; each release package has one",
      ),
    ),
  );
  render(<ThirdPartyNotices load={load} />);
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Third-party notices" })));
  const alert = within(screen.getByRole("dialog")).getByRole("alert");
  expect(alert.textContent).toMatch(/^The notices could not be read: /);
  expect(alert.textContent).toContain("each release package has one");
  expect(within(screen.getByRole("dialog")).queryByLabelText("Notices")).toBeNull();
});

test("a build that cannot run the command (the phone) shows no button", () => {
  vi.spyOn(platform, "canRun").mockImplementation((command) => command !== "third_party_notices");
  const { container } = render(<ThirdPartyNotices load={() => Promise.resolve(TEXT)} />);
  expect(container.innerHTML).toBe("");
});
