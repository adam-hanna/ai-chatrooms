// The groups of the settings page (docs/design-m4.md, sections 9 and 14.3).
// Until issue 5.1 builds them, the M4 groups show a heading and "Not built yet.".

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { CoreError } from "../../core/errors";
import { DATA_INFO, NOTIFICATION_SETTINGS, PROVIDER_SETTINGS } from "../../state/fakeCore";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import { SettingsPage } from "./SettingsPage";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const done = () => Promise.resolve();

test("the page mounts each group in order, and the M4 groups are not built yet", async () => {
  render(
    <SettingsPage
      defaults={BUILT_IN_DEFAULTS}
      onSave={done}
      onClose={() => undefined}
      providersGroup={{
        statuses: [],
        settings: PROVIDER_SETTINGS,
        onCheckAgain: done,
        onChooseCli: done,
        onClearCli: done,
        onSetApiKeyFallback: done,
      }}
      roomDefaultsGroup={{ defaults: DEFAULT_ROOM_SETTINGS, onSave: done }}
      notificationsGroup={{ settings: NOTIFICATION_SETTINGS, onSave: done, onTest: done }}
      dataGroup={{
        info: DATA_INFO,
        rooms: [],
        onReveal: done,
        onExport: () => Promise.resolve(null),
      }}
    />,
  );
  await settle();
  const groups = screen
    .getAllByRole("group")
    .map((group) => group.querySelector("legend")?.textContent);
  expect(groups).toEqual([
    "Providers",
    "Defaults for new agents",
    "Defaults for new rooms",
    "Notifications",
    "Data",
  ]);
  expect(screen.getAllByText("Not built yet.")).toHaveLength(4);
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
  expect(screen.queryByText("Not built yet.")).toBeNull();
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
  expect(screen.queryByText("Not built yet.")).toBeNull();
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
  expect(screen.getByRole("group", { name: "Defaults for new rooms" })).toBeTruthy();
  expect(screen.getAllByText("Not built yet.")).toHaveLength(1);
});

test("a read that is not built yet (the kind internal) shows Not built yet, not an error", async () => {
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
  expect(within(data).getByText("Not built yet.")).toBeTruthy();
  expect(within(data).queryByRole("alert")).toBeNull();
  expect(within(data).queryByRole("button", { name: "Try again" })).toBeNull();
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
