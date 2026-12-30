// The desktop keeps its rule for a create (review of PR #608, P1-A): the
// new room shows when the create ends, also when the user chose another room
// while it ran. Only the phone keeps the page that shows
// (`App.phone.create.test.tsx`).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { App } from "./App";
import { resetSeen, seen } from "./features/room/testDoubles";
import { type CommandName, FakeCore, INFO } from "./state/fakeCore";
import { flushPromises, HUMAN, member, messages, provider, summary } from "./state/testing";
import { failOnConsoleErrors, settle, settledScreen } from "./state/testingDom";

vi.mock("./features/timeline/Timeline", async () => ({
  Timeline: (await import("./features/room/testDoubles")).TimelineDouble,
}));
vi.mock("./features/wizard/Wizard", async () => ({
  Wizard: (await import("./features/room/testDoubles")).WizardDouble,
}));

failOnConsoleErrors();

beforeEach(() => resetSeen());
afterEach(async () => {
  cleanup();
  await flushPromises();
});

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

test("the desktop: a create that ends after the user chose another room shows the new room", async () => {
  const second = summary({ id: "room-2", name: "Second room" });
  const made = summary({ id: "room-new", name: "New loop" });
  const core = new FakeCore();
  render(<App api={core.api} />);
  await settle(() => core.listen());
  fireEvent.pointerDown(window);
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [summary(), second]);
  });
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", { room: summary(), members: [HUMAN, member("impl")] });
    core.resolve("readMessages", messages(1, 2));
  });
  const rooms = screen.getByRole("navigation", { name: "Rooms" });
  await settle(() => fireEvent.click(within(rooms).getByRole("button", { name: "New room" })));
  expect(seen.wizard).not.toBeNull();
  let created: Promise<void> | undefined;
  await settle(() => {
    created = seen.wizard?.onCreate({
      fullAuto: false,
      name: "New loop",
      brief: "",
      repoPath: "/work/repo",
      baseBranch: null,
      settings: summary().settings,
      agents: [],
      moderator: null,
    });
  });
  // The user chooses another room while the create runs.
  await settle(() => fireEvent.click(within(rooms).getByRole("button", { name: /^Second room/ })));
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", { room: second, members: [HUMAN, member("impl")] });
    core.resolve("readMessages", messages(1, 2));
  });
  (await settledScreen()).getByRole("heading", { name: "Second room" });
  await settle(() =>
    core.resolve("createRoom", {
      room: made,
      members: [HUMAN, member("impl", { roomId: made.id })],
    }),
  );
  await expect(created).resolves.toBeUndefined();
  // As before PR #608: the new room shows.
  (await settledScreen()).getByRole("heading", { name: "New loop" });
  expect(screen.queryByText("The room New loop was made.")).toBeNull();
});
