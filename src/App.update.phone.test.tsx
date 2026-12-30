// Each update command is desktop only (docs/design-updater.md, section 4.2):
// a build that cannot run them (the phone) shows no part of the updater,
// also when a status comes.

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { App } from "./App";
import { FakeCore, INFO, UPDATE_STATUS } from "./state/fakeCore";
import { flushPromises, provider } from "./state/testing";
import { failOnConsoleErrors, settle } from "./state/testingDom";

vi.mock("./core/platform", async (original) => {
  const real = await original<typeof import("./core/platform")>();
  return {
    ...real,
    platform: { ...real.platform, form: "phone", canRun: () => false },
  };
});

failOnConsoleErrors();

afterEach(async () => {
  cleanup();
  await flushPromises();
});

test("no sidebar line and no page of the updater on a phone", async () => {
  const core = new FakeCore();
  render(<App api={core.api} />);
  await settle(() => core.listen());
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", []);
  });
  await settle(() =>
    core.emit({
      name: "update://changed",
      payload: {
        ...UPDATE_STATUS,
        configured: true,
        offer: {
          version: "9.0.0",
          date: null,
          notes: null,
          action: { kind: "install" },
          skipped: false,
          path: null,
        },
      },
    }),
  );
  expect(screen.queryByText(/is available/)).toBeNull();
  await settle(() =>
    core.emit({
      name: "update://changed",
      payload: { ...UPDATE_STATUS, phase: { kind: "installing" } },
    }),
  );
  expect(screen.queryByText(/Installing/)).toBeNull();
  expect(screen.getByRole("navigation", { name: "Rooms" })).toBeTruthy();
});
