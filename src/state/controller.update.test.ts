// The state of the updater in the UI state (docs/design-updater.md, sections
// 4.1 and 4.2): the reducer keeps the full `UpdateStatus`, the controller
// reads it after the start of the core, and `update://changed` replaces it.

import { afterEach, describe, expect, test } from "vitest";
import type { UpdateStatus } from "../bindings/UpdateStatus";
import type { CoreEvent } from "../core/events";
import { createCoreController } from "./controller";
import { DATA_INFO, FakeCore, INFO, UPDATE_STATUS } from "./fakeCore";
import { initialState, reduce } from "./reducer";
import { flushPromises } from "./testing";

const flush = flushPromises;
let stops: (() => void)[] = [];

afterEach(() => {
  for (const stop of stops) {
    stop();
  }
  stops = [];
});

const DOWNLOADING: UpdateStatus = {
  ...UPDATE_STATUS,
  configured: true,
  offer: {
    version: "0.3.0",
    date: null,
    notes: null,
    action: { kind: "install" },
    skipped: false,
    path: null,
  },
  phase: { kind: "downloading", done: 12, total: 90 },
};

function updateChanged(status: UpdateStatus): CoreEvent {
  return { name: "update://changed", payload: status };
}

describe("the reducer", () => {
  test("the state of the updater is null until the first value", () => {
    expect(initialState.update).toBeNull();
  });

  test("a read and the event each replace the whole state", () => {
    const read = reduce(initialState, { type: "update", status: UPDATE_STATUS });
    expect(read.update).toEqual(UPDATE_STATUS);
    const event = reduce(read, { type: "event", event: updateChanged(DOWNLOADING) });
    expect(event.update).toEqual(DOWNLOADING);
    // Nothing else changes.
    expect({ ...event, update: null }).toEqual(initialState);
  });
});

describe("the controller", () => {
  test("reads the state after the start of the core, not before", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    stops.push(controller.start());
    core.listen();
    await flush();
    expect(core.log).not.toContain("getUpdateStatus");
    core.resolve("appInfo", INFO);
    await flush();
    expect(core.log.filter((step) => step === "getUpdateStatus")).toHaveLength(1);
    expect(controller.getState().update).toEqual(UPDATE_STATUS);
  });

  test("an event during the read wins over the result of the read", async () => {
    const core = new FakeCore();
    core.manual("getUpdateStatus");
    const controller = createCoreController(core.api);
    stops.push(controller.start());
    core.listen();
    await flush();
    core.resolve("appInfo", INFO);
    await flush();
    core.emit(updateChanged(DOWNLOADING));
    core.resolve("getUpdateStatus", UPDATE_STATUS);
    await flush();
    expect(controller.getState().update).toEqual(DOWNLOADING);
  });

  test("a failed read changes nothing, and the next event gives the state", async () => {
    const core = new FakeCore();
    core.manual("getUpdateStatus");
    const controller = createCoreController(core.api);
    stops.push(controller.start());
    core.listen();
    await flush();
    core.resolve("appInfo", INFO);
    await flush();
    core.reject("getUpdateStatus", { kind: "internal", message: "no" });
    await flush();
    const state = controller.getState();
    expect(state.update).toBeNull();
    expect(Object.values(state.readErrors).every((error) => error === null)).toBe(true);
    core.emit(updateChanged(UPDATE_STATUS));
    expect(controller.getState().update).toEqual(UPDATE_STATUS);
  });
});

describe("the reads of U7 (section 16, U7)", () => {
  async function started(): Promise<{
    core: FakeCore;
    controller: ReturnType<typeof createCoreController>;
  }> {
    const core = new FakeCore();
    core.manual("getUpdateStatus");
    const controller = createCoreController(core.api);
    stops.push(controller.start());
    core.listen();
    await flush();
    core.resolve("appInfo", INFO);
    await flush();
    return { core, controller };
  }

  const reads = (core: FakeCore) => core.log.filter((step) => step === "getUpdateStatus").length;

  test("a resync reads the state again: a build with no plugins.updater sends no event", async () => {
    const { core, controller } = await started();
    core.resolve("getUpdateStatus", UPDATE_STATUS);
    await flush();
    expect(reads(core)).toBe(1);
    // The other reads of the resync wait for the test; only this one matters.
    void controller.resync();
    await flush();
    expect(reads(core)).toBe(2);
    core.resolve("getUpdateStatus", DOWNLOADING);
    await flush();
    expect(controller.getState().update).toEqual(DOWNLOADING);
  });

  test("reload reads the state again only while it is missing", async () => {
    const { core, controller } = await started();
    core.reject("getUpdateStatus", { kind: "internal", message: "no" });
    await flush();
    expect(controller.getState().update).toBeNull();
    const reload = controller.reload();
    await flush();
    expect(reads(core)).toBe(2);
    core.resolve("getUpdateStatus", UPDATE_STATUS);
    await reload;
    expect(controller.getState().update).toEqual(UPDATE_STATUS);
    // With a state, reload does not read it.
    await controller.reload();
    expect(reads(core)).toBe(2);
  });

  test("a resync before the start of the core does not read the state", async () => {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    stops.push(controller.start());
    core.listen();
    await flush();
    void controller.resync();
    void controller.reload();
    await flush();
    expect(reads(core)).toBe(0);
  });
});

describe("delete the database copies (section 8.3)", () => {
  async function started(): Promise<{
    core: FakeCore;
    controller: ReturnType<typeof createCoreController>;
  }> {
    const core = new FakeCore();
    const controller = createCoreController(core.api);
    stops.push(controller.start());
    core.listen();
    await flush();
    core.resolve("appInfo", INFO);
    await flush();
    return { core, controller };
  }

  test("calls the core, then reads the data info again", async () => {
    const { core, controller } = await started();
    core.manual("deleteDatabaseCopies");
    const done = controller.deleteDatabaseCopies();
    await flush();
    expect(core.log).toContain("deleteDatabaseCopies");
    expect(core.log).not.toContain("getDataInfo");
    core.resolve("deleteDatabaseCopies", undefined);
    await done;
    expect(core.log.slice(-2)).toEqual(["deleteDatabaseCopies", "getDataInfo"]);
    expect(controller.getState().dataInfo).toEqual(DATA_INFO);
  });

  test("reads the data info again also after an error, and rejects", async () => {
    const { core, controller } = await started();
    core.manual("deleteDatabaseCopies");
    const done = controller.deleteDatabaseCopies();
    await flush();
    core.reject("deleteDatabaseCopies", { kind: "internal", message: "no" });
    await expect(done).rejects.toMatchObject({ kind: "internal" });
    expect(core.log.slice(-2)).toEqual(["deleteDatabaseCopies", "getDataInfo"]);
    expect(controller.getState().dataInfo).toEqual(DATA_INFO);
  });
});
