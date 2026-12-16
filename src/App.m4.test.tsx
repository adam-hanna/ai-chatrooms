// The M4 glue of the shell (docs/design-m4.md, sections 8.2, 8.3, 9 and
// 14.3): the room actions reach the core with the ID of the room, the wizard
// gets the room defaults, and the settings page gets the failed reads.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import { CoreError } from "./core/errors";
import { resetSeen, seen } from "./features/room/testDoubles";
import { DEFAULT_ROOM_SETTINGS } from "./features/roomSettings/limits";
import { APPLIES_AT_START, NOT_TRUSTED_INDICATOR, TRUST_LABEL } from "./features/trust/RepoTrust";
import { type CommandName, DATA_INFO, FakeCore, INFO } from "./state/fakeCore";
import {
  flushPromises,
  HUMAN,
  member,
  messages,
  provider,
  ROOM_ID,
  snapshot,
  summary,
} from "./state/testing";
import { failOnConsoleErrors, settle, settled, settledScreen } from "./state/testingDom";

// The shell tests check the props that the parts get, not their output.
vi.mock("./features/timeline/Timeline", async () => ({
  Timeline: (await import("./features/room/testDoubles")).TimelineDouble,
}));
vi.mock("./features/composer/Composer", async () => ({
  Composer: (await import("./features/room/testDoubles")).ComposerDouble,
}));
vi.mock("./features/members/MembersPanel", async () => ({
  MembersPanel: (await import("./features/room/testDoubles")).MembersPanelDouble,
}));
vi.mock("./features/roomSettings/RoomSettings", async () => ({
  RoomSettings: (await import("./features/room/testDoubles")).RoomSettingsDouble,
}));
vi.mock("./features/roomSettings/RoomActions", async () => ({
  RoomActions: (await import("./features/room/testDoubles")).RoomActionsDouble,
}));
vi.mock("./features/wizard/Wizard", async () => ({
  Wizard: (await import("./features/room/testDoubles")).WizardDouble,
}));
vi.mock("./features/settings/SettingsPage", async () => ({
  SettingsPage: (await import("./features/room/testDoubles")).SettingsPageDouble,
}));

failOnConsoleErrors();

beforeEach(() => {
  resetSeen();
});

afterEach(async () => {
  cleanup();
  await flushPromises();
});

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

/** Starts the app on a fake core that is ready, and shows the room `ROOM_ID`. */
async function startRoom(core = new FakeCore()): Promise<FakeCore> {
  render(<App api={core.api} />);
  await settle(() => core.listen());
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [summary()]);
  });
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", snapshot([HUMAN, member("impl")]));
    core.resolve("readMessages", messages(1, 2));
  });
  (await settledScreen()).getByRole("heading", { name: "Review loop" });
  return core;
}

describe("M4: the glue of the shell", () => {
  test("Export and Delete of the room actions go to the core with the ID of the room", async () => {
    const core = await startRoom();
    let exported: Promise<unknown> | undefined;
    let deleted: Promise<void> | undefined;
    await settle(() => {
      exported = seen.roomActions?.onExport("json");
      deleted = seen.roomActions?.onDelete();
    });
    expect(core.calls("exportRoom")).toEqual([[ROOM_ID, "json"]]);
    expect(core.calls("deleteRoom")).toEqual([[ROOM_ID]]);
    const receipt = { path: "/out/room.json", bytes: 10 };
    await settle(() => {
      core.resolve("exportRoom", receipt);
      core.resolve("deleteRoom", undefined);
    });
    await expect(exported).resolves.toEqual(receipt);
    await expect(deleted).resolves.toBeUndefined();
  });

  test("the wizard gets the room defaults that the start read", async () => {
    await startRoom();
    fireEvent.click(screen.getByRole("button", { name: "New room" }));
    await settled(() => expect(seen.wizard).not.toBeNull());
    expect(seen.wizard?.roomDefaults).toEqual(DEFAULT_ROOM_SETTINGS);
  });

  test("the settings page gets the failed read of a group, and Try again reads again", async () => {
    const core = new FakeCore();
    core.manual("getDataInfo");
    await startRoom(core);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
    await settle(() => core.reject("getDataInfo", { kind: "io", message: "disk" }));
    expect(seen.settings?.dataGroup).toBeNull();
    expect(seen.settings?.groupErrors).toEqual({
      providersGroup: null,
      roomDefaultsGroup: null,
      notificationsGroup: null,
      dataGroup: new CoreError("io", "disk"),
    });
    // No error on the page outside the group.
    expect(screen.queryByRole("alert")).toBeNull();
    await settle(() => {
      void seen.settings?.onRetryRead?.();
    });
    expect(core.calls("getDataInfo")).toHaveLength(1);
    await settle(() => core.resolve("getDataInfo", DATA_INFO));
    expect(seen.settings?.groupErrors?.dataGroup).toBeNull();
    expect(seen.settings?.dataGroup).not.toBeNull();
  });

  test("issue #370: a room on a repository that is not trusted shows the quiet indicator, and the switch in Room settings changes it", async () => {
    const core = await startRoom();
    const repo = summary().repoPath ?? "";
    expect(core.calls("getRepoTrust")).toEqual([[repo]]);
    const notTrusted = { path: repo, root: repo, trusted: false, settings: [], instructions: [] };
    await settle(() => core.resolve("getRepoTrust", notTrusted));
    // The indicator is quiet text, no warning badge.
    const indicator = screen.getByText(NOT_TRUSTED_INDICATOR);
    expect(indicator.className).toBe("repo-trust-indicator");
    expect(indicator.closest(".member-warning")).toBeNull();

    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Room settings" })));
    await settle(() => core.resolve("getRepoTrust", notTrusted));
    screen.getByText(APPLIES_AT_START);
    await settle(() => fireEvent.click(screen.getByRole("checkbox", { name: TRUST_LABEL })));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Trust" })));
    expect(core.calls("setRepoTrust")).toEqual([[repo, true]]);
    await settle(() => core.resolve("setRepoTrust", { ...notTrusted, trusted: true }));
    expect(screen.queryByText(NOT_TRUSTED_INDICATOR)).toBeNull();
    expect(screen.getByRole("checkbox", { name: TRUST_LABEL })).toHaveProperty("checked", true);
  });
});
