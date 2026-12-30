// The groups of the settings page (docs/design-m4.md, sections 9 and 14.3):
// the order, and the failed read of a group. Each group has its own test file.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { CoreError } from "../../core/errors";
import { DATA_INFO, NOTIFICATION_SETTINGS, PROVIDER_SETTINGS } from "../../state/fakeCore";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import { SettingsPage } from "./SettingsPage";

// Phone issue 2.2: the group "Remote access" reads the core itself, so these
// tests of the M4 groups give it a stand-in (its own tests are in
// src/features/remote/).
vi.mock("../remote/entry", () => ({
  RemoteSettingsGroup: () => (
    <fieldset className="settings-group">
      <legend>Remote access</legend>
    </fieldset>
  ),
}));

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const done = () => Promise.resolve();

test("the page mounts each group in order", async () => {
  render(
    <SettingsPage
      defaults={BUILT_IN_DEFAULTS}
      onSave={done}
      onClose={() => undefined}
      providersGroup={{
        statuses: [],
        settings: PROVIDER_SETTINGS,
        change: { running: null, results: {} },
        settingsReadFailed: false,
        onCheckAgain: done,
        onChooseCli: done,
        onClearCli: done,
        onSetApiKeyFallback: done,
        onDismissResult: () => undefined,
      }}
      roomDefaultsGroup={{ defaults: DEFAULT_ROOM_SETTINGS, onSave: done }}
      notificationsGroup={{ settings: NOTIFICATION_SETTINGS, onSave: done, onTest: done }}
      dataGroup={{
        info: DATA_INFO,
        rooms: [],
        onReveal: done,
        onExport: () => Promise.resolve(null),
        onDeleteCopies: done,
      }}
    />,
  );
  await settle();
  const groups = [...document.querySelectorAll("fieldset.settings-group > legend")].map(
    (legend) => legend.textContent,
  );
  expect(groups).toEqual([
    "Providers",
    "Defaults for new agents",
    "Defaults for new rooms",
    "Notifications",
    "Data",
    "Remote access",
  ]);
});

test("a group whose value is not read yet does not show", async () => {
  render(
    <SettingsPage
      defaults={BUILT_IN_DEFAULTS}
      onSave={done}
      onClose={() => undefined}
      providersGroup={null}
      dataGroup={null}
    />,
  );
  await settle();
  expect(screen.getByRole("group", { name: "Defaults for new agents" })).toBeTruthy();
  expect(screen.queryByRole("group", { name: "Providers" })).toBeNull();
  expect(screen.queryByRole("group", { name: "Data" })).toBeNull();
});

test("a failed read shows its error text in the place of its group, and Try again reads again", async () => {
  const retry = vi.fn(() => Promise.resolve());
  render(
    <SettingsPage
      defaults={BUILT_IN_DEFAULTS}
      onSave={done}
      onClose={() => undefined}
      providersGroup={null}
      roomDefaultsGroup={null}
      groupErrors={{
        providersGroup: null,
        roomDefaultsGroup: new CoreError("unavailable", "not built"),
        dataGroup: new CoreError("io", "disk"),
      }}
      onRetryRead={retry}
    />,
  );
  await settle();
  const rooms = screen.getByRole("group", { name: "Defaults for new rooms" });
  expect(within(rooms).getByRole("alert").textContent).toBe(
    "The settings could not be read: not built",
  );
  const data = screen.getByRole("group", { name: "Data" });
  expect(within(data).getByRole("alert").textContent).toContain("The settings could not be read");
  // No error and no value: the group does not show.
  expect(screen.queryByRole("group", { name: "Providers" })).toBeNull();
  fireEvent.click(within(rooms).getByRole("button", { name: "Try again" }));
  expect(retry).toHaveBeenCalledTimes(1);
});

test("a failed read again shows its error above the group with its older value", async () => {
  render(
    <SettingsPage
      defaults={BUILT_IN_DEFAULTS}
      onSave={done}
      onClose={() => undefined}
      roomDefaultsGroup={{ defaults: DEFAULT_ROOM_SETTINGS, onSave: done }}
      groupErrors={{ roomDefaultsGroup: new CoreError("unavailable", "locked") }}
    />,
  );
  await settle();
  expect(screen.getByRole("alert").textContent).toBe(
    "The settings could not be read again: locked",
  );
  // With no call to read again, no button shows.
  expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  // The group shows below with its older value.
  const rooms = screen.getByRole("group", { name: "Defaults for new rooms" });
  expect(within(rooms).getByLabelText<HTMLInputElement>("Depth cap").value).toBe(
    String(DEFAULT_ROOM_SETTINGS.depthCap),
  );
});

test("a failed read of the kind internal is an error with Try again: each group is built", async () => {
  render(
    <SettingsPage
      defaults={BUILT_IN_DEFAULTS}
      onSave={done}
      onClose={() => undefined}
      dataGroup={null}
      groupErrors={{ dataGroup: new CoreError("internal", "not implemented") }}
      onRetryRead={() => Promise.resolve()}
    />,
  );
  await settle();
  const data = screen.getByRole("group", { name: "Data" });
  expect(within(data).getByRole("alert").textContent).toBe(
    "The settings could not be read: not implemented",
  );
  expect(within(data).getByRole("button", { name: "Try again" })).toBeTruthy();
});

test("Escape closes the page only in a form of a group, as in M3", async () => {
  const onClose = vi.fn();
  render(<SettingsPage defaults={BUILT_IN_DEFAULTS} onSave={done} onClose={onClose} />);
  await settle();
  fireEvent.keyDown(screen.getByRole("heading", { name: "Settings" }), { key: "Escape" });
  fireEvent.keyDown(screen.getByRole("button", { name: "Close" }), { key: "Escape" });
  expect(onClose).not.toHaveBeenCalled();
  fireEvent.keyDown(screen.getByLabelText("Permission preset"), { key: "Escape" });
  expect(onClose).toHaveBeenCalledTimes(1);
});
