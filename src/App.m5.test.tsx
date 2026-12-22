// The M5 glue of the shell (docs/design-m5.md, section 15.7): the room view
// gives the members panel the three props of the moderator dialog, and the
// call `setModerator` reaches the core with the ID of the room.

import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import type { NewModerator } from "./bindings/NewModerator";
import { resetSeen, seen } from "./features/room/testDoubles";
import { type CommandName, FakeCore, INFO } from "./state/fakeCore";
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
import { failOnConsoleErrors, settle, settledScreen } from "./state/testingDom";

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

const MODERATOR: NewModerator = {
  name: "moderator",
  settings: {
    provider: "a",
    model: null,
    effort: null,
    about: "",
    prompt: "Route the work.",
    contextPolicy: null,
    compactThreshold: null,
  },
};

describe("M5: the glue of the shell", () => {
  test("the members panel gets the moderator dialog props, and setModerator reaches the core", async () => {
    const core = await startRoom();
    const props = seen.members;
    expect(props?.addModeratorOpen).toBe(false);
    expect(typeof props?.onAddModeratorClose).toBe("function");
    let set: Promise<void> | undefined;
    await settle(() => {
      set = props?.onSetModerator?.(MODERATOR);
    });
    expect(core.calls("setModerator")).toEqual([[ROOM_ID, MODERATOR]]);
    await settle(() => core.resolve("setModerator", member("moderator")));
    await expect(set).resolves.toBeUndefined();
  });
});
