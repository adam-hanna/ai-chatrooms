// The groups of the settings page (docs/design-m4.md, sections 9 and 14.3).
// Until issue 5.1 builds them, the M4 groups show a heading and "Not built yet.".

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, test } from "vitest";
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
