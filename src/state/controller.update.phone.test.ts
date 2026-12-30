// Each update command is desktop only (docs/design-updater.md, section 4.2):
// the phone never sends `get_update_status`, at the start, at a resync or at
// a reload.

import { afterEach, expect, test, vi } from "vitest";
import { createCoreController } from "./controller";
import { FakeCore, INFO } from "./fakeCore";
import { flushPromises } from "./testing";

vi.mock("../core/platform", async (original) => {
  const real = await original<typeof import("../core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone", canRun: () => false } };
});

let stop: (() => void) | null = null;

afterEach(() => {
  stop?.();
  stop = null;
});

test("the phone sends no get_update_status", async () => {
  const core = new FakeCore();
  const controller = createCoreController(core.api);
  stop = controller.start();
  core.listen();
  await flushPromises();
  core.resolve("appInfo", INFO);
  await flushPromises();
  void controller.resync();
  void controller.reload();
  await flushPromises();
  expect(core.log).not.toContain("getUpdateStatus");
  expect(controller.getState().update).toBeNull();
});
