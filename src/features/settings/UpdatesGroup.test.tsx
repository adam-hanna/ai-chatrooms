// The settings group "Updates" (docs/design-updater.md, sections 5.2 and
// 9.1).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import { CoreError } from "../../core/errors";
import { DATA_INFO, UPDATE_STATUS } from "../../state/fakeCore";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { SettingsPage } from "./SettingsPage";
import { UpdatesGroup, type UpdatesGroupProps } from "./UpdatesGroup";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const CONFIGURED: UpdateStatus = { ...UPDATE_STATUS, configured: true };

function show(status: UpdateStatus, change: Partial<UpdatesGroupProps> = {}) {
  const props: UpdatesGroupProps = {
    status,
    onSetAutoCheck: vi.fn<(on: boolean) => Promise<void>>(() => Promise.resolve()),
    onCheck: vi.fn<() => Promise<void>>(() => Promise.resolve()),
    onOpen: vi.fn<(from: HTMLElement) => void>(),
    formatTime: () => "the time",
    ...change,
  };
  const view = render(<UpdatesGroup {...props} />);
  const group = () => screen.getByRole("group", { name: "Updates" });
  return { props, group, ...view };
}

describe("the group", () => {
  test("a build with no public key: the version and the text, no switch", () => {
    const { group } = show(UPDATE_STATUS);
    expect(within(group()).getByText("1.2.3")).toBeTruthy();
    expect(within(group()).getByText("Updates are not set up in this build.")).toBeTruthy();
    expect(within(group()).queryByRole("checkbox")).toBeNull();
    expect(within(group()).queryByRole("button", { name: "Check now" })).toBeNull();
  });

  test("the switch shows the value of the core and sends the change", async () => {
    const { group, props } = show(CONFIGURED);
    const toggle = within(group()).getByRole("checkbox", { name: "Check for updates" });
    expect((toggle as HTMLInputElement).checked).toBe(true);
    // What a check sends (decision D7).
    expect(toggle.getAttribute("aria-describedby")).toBeTruthy();
    expect(within(group()).getByText(/^A check asks GitHub for one public file\./)).toBeTruthy();
    await settle(() => fireEvent.click(toggle));
    expect(props.onSetAutoCheck).toHaveBeenCalledWith(false);
  });

  test("Check now with the time and the result of the last check", async () => {
    const { group, props, rerender } = show({
      ...CONFIGURED,
      lastCheck: { at: 1, ok: true },
    });
    expect(
      within(group()).getByText("Last check: the time. This is the newest version."),
    ).toBeTruthy();
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Check now" })));
    expect(props.onCheck).toHaveBeenCalledTimes(1);
    rerender(
      <UpdatesGroup {...props} status={{ ...CONFIGURED, lastCheck: { at: 1, ok: false } }} />,
    );
    expect(within(group()).getByText("The last check failed (the time).")).toBeTruthy();
  });

  test("with the switch off, Check now sends nothing", () => {
    const { group, props } = show({ ...CONFIGURED, autoCheck: false });
    const check = within(group()).getByRole("button", { name: "Check now" });
    expect(check.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(check);
    expect(props.onCheck).not.toHaveBeenCalled();
    expect(within(group()).getByText(/Turn on “Check for updates” to check\./)).toBeTruthy();
  });

  test("Check now sends nothing while another step runs", () => {
    for (const phase of [
      { kind: "checking" as const },
      { kind: "downloading" as const, done: 1, total: 2 },
      { kind: "confirm" as const, working: [] },
    ]) {
      const { group, props, unmount } = show({ ...CONFIGURED, phase });
      const check = within(group()).getByRole("button", { name: "Check now" });
      expect(check.getAttribute("aria-disabled")).toBe("true");
      fireEvent.click(check);
      expect(props.onCheck).not.toHaveBeenCalled();
      unmount();
    }
  });

  test("the switch sends one change at a time", async () => {
    const call = deferred<void>();
    const { group, props } = show(CONFIGURED, { onSetAutoCheck: vi.fn(() => call.promise) });
    const toggle = within(group()).getByRole("checkbox", { name: "Check for updates" });
    fireEvent.click(toggle);
    fireEvent.click(toggle);
    expect(props.onSetAutoCheck).toHaveBeenCalledTimes(1);
    await settle(() => call.resolve());
  });

  test("the text on what a check sends names the update component", () => {
    const { group } = show(CONFIGURED);
    expect(
      within(group()).getByText(
        /It sends the name and version of the update component, and no identifier/,
      ),
    ).toBeTruthy();
  });

  test("a failed check shows the error of the core", async () => {
    const { group } = show(CONFIGURED, {
      onCheck: () => Promise.reject(new CoreError("unavailable", "Updates are off.")),
    });
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Check now" })));
    expect(within(group()).getByRole("alert").textContent).toBe(
      "The check did not start: Updates are off.",
    );
  });

  test("the offer, also a skipped one, opens the dialog", () => {
    const offer = {
      version: "0.3.0",
      date: null,
      notes: null,
      action: { kind: "install" as const },
      skipped: true,
      path: null,
    };
    const { group, props } = show({ ...CONFIGURED, offer });
    expect(
      within(group()).getByText("Version 0.3.0 is available. You skipped this version."),
    ).toBeTruthy();
    const open = within(group()).getByRole("button", { name: "Show update" });
    fireEvent.click(open);
    expect(props.onOpen).toHaveBeenCalledWith(open);
  });
});

test("the settings page shows the group after the group Data", async () => {
  render(
    <SettingsPage
      defaults={BUILT_IN_DEFAULTS}
      onSave={() => Promise.resolve()}
      onClose={() => undefined}
      dataGroup={{
        info: DATA_INFO,
        rooms: [],
        onReveal: () => Promise.resolve(),
        onExport: () => Promise.resolve(null),
        onDeleteCopies: () => Promise.resolve(),
      }}
      updatesGroup={{
        status: UPDATE_STATUS,
        onSetAutoCheck: () => Promise.resolve(),
        onCheck: () => Promise.resolve(),
        onOpen: () => undefined,
      }}
    />,
  );
  await settle();
  const groups = [...document.querySelectorAll("fieldset.settings-group > legend")].map(
    (legend) => legend.textContent,
  );
  // Phone issue 2.2: "Remote access" comes last.
  expect(groups.slice(-3)).toEqual(["Data", "Updates", "Remote access"]);
});
