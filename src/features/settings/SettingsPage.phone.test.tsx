// The phone form of the settings page (docs/design-phone.md, section 14.2,
// "Settings"; phone issue 3.3): a list of the groups, one group as a sub
// page, and no action that only the computer has.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { DATA_INFO, NOTIFICATION_SETTINGS, PROVIDER_SETTINGS } from "../../state/fakeCore";
import { deferred, provider, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import type { PageGuard } from "../roomSettings/Modal";
import { SubPageHarness } from "../roomSettings/subPage.testing";
import { AT_THE_COMPUTER } from "./DataGroup";
import { NOTIFICATIONS_REASON } from "./NotificationsGroup";
import { SettingsPage, type SettingsPageProps } from "./SettingsPage";

vi.mock("../../core/platform", async (original) => {
  const real = await original<typeof import("../../core/platform")>();
  const phone = await import("../../phone/core/platform");
  return { ...real, platform: phone.platform };
});

failOnConsoleErrors();
afterEach(() => cleanup());

const done = () => Promise.resolve();

function props(change: Partial<SettingsPageProps> = {}): SettingsPageProps {
  return {
    defaults: BUILT_IN_DEFAULTS,
    onSave: done,
    onClose: () => undefined,
    providersGroup: {
      statuses: [provider("a", { displayName: "Alpha CLI" })],
      settings: PROVIDER_SETTINGS,
      change: { running: null, results: {} },
      settingsReadFailed: false,
      onCheckAgain: done,
      onChooseCli: done,
      onClearCli: done,
      onSetApiKeyFallback: done,
      onDismissResult: () => undefined,
    },
    roomDefaultsGroup: { defaults: DEFAULT_ROOM_SETTINGS, onSave: done },
    notificationsGroup: { settings: NOTIFICATION_SETTINGS, onSave: done, onTest: done },
    dataGroup: {
      info: DATA_INFO,
      rooms: [summary()],
      onReveal: done,
      onExport: () => Promise.resolve(null),
      onDeleteCopies: done,
    },
    ...change,
  };
}

function renderPage(change: Partial<SettingsPageProps> = {}, guard?: PageGuard) {
  render(
    <SubPageHarness guard={guard}>
      <SettingsPage {...props(change)} />
    </SubPageHarness>,
  );
}

function subPage() {
  return within(screen.getByTestId("sub-page"));
}

async function open(name: string): Promise<void> {
  await settle(() => fireEvent.click(screen.getByRole("button", { name })));
  expect(screen.getByTestId("sub-page").getAttribute("aria-label")).toBe(name);
}

test("the page is a list of the groups, with no heading and no Close of its own", async () => {
  renderPage();
  await settle();
  const list = screen.getByRole("list", { name: "Settings groups" });
  expect(
    within(list)
      .getAllByRole("button")
      .map((button) => button.textContent),
  ).toEqual([
    "Providers",
    "Defaults for new agents",
    "Defaults for new rooms",
    "Notifications",
    "Data",
    "This phone",
  ]);
  // The page bar of the shell has the heading and Back.
  expect(screen.queryByRole("heading", { level: 1 })).toBeNull();
  expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
  // No group shows before a tap.
  expect(document.querySelector("fieldset.settings-group")).toBeNull();
});

test("a group opens as a sub page", async () => {
  renderPage();
  await settle();
  await open("Defaults for new rooms");
  expect(subPage().getByRole("group", { name: "Defaults for new rooms" })).toBeTruthy();
  expect(subPage().getByLabelText("Turn budget")).toBeTruthy();
});

test("the actions that only the computer has do not show", async () => {
  renderPage();
  await settle();
  await open("Providers");
  expect(subPage().queryByRole("button", { name: "Choose CLI…" })).toBeNull();
  expect(subPage().getByRole("button", { name: "Check again" })).toBeTruthy();
  cleanup();
  renderPage();
  await settle();
  await open("Notifications");
  expect(subPage().queryByRole("button", { name: "Send a test notification" })).toBeNull();
  cleanup();
  renderPage();
  await settle();
  await open("Data");
  expect(subPage().queryByRole("button", { name: /file manager/ })).toBeNull();
  expect(subPage().queryByRole("button", { name: "Export room…" })).toBeNull();
  expect(subPage().getByText(AT_THE_COMPUTER)).toBeTruthy();
});

test("the group 'Updates' does not show on the phone when the app gives it no status", async () => {
  renderPage({ updatesGroup: null });
  await settle();
  expect(screen.queryByRole("button", { name: "Updates" })).toBeNull();
});

test("a save of a switch holds the page of the group with its reason", async () => {
  const holds: string[] = [];
  const guard: PageGuard = {
    hold(reason) {
      holds.push(reason);
      return () => holds.splice(holds.indexOf(reason), 1);
    },
  };
  const save = deferred<void>();
  renderPage(
    {
      notificationsGroup: {
        settings: NOTIFICATION_SETTINGS,
        onSave: () => save.promise,
        onTest: done,
      },
    },
    guard,
  );
  await settle();
  await open("Notifications");
  const box = subPage().getAllByRole("checkbox")[0];
  if (box === undefined) throw new Error("no switch");
  await settle(() => fireEvent.click(box));
  expect(holds).toEqual([NOTIFICATIONS_REASON]);
  await settle(() => save.resolve());
  expect(holds).toEqual([]);
});
