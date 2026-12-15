// @vitest-environment node
// The M4 parts of the controller (docs/design-m4.md, sections 8.3, 9 and
// 14): the reads of the settings groups, the saves that read again, the
// calls of the new commands and the event `room://deleted`.

import { afterEach, describe, expect, test } from "vitest";
import { CoreError } from "../core/errors";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import { createCoreController } from "./controller";
import { DATA_INFO, FakeCore, INFO, NOTIFICATION_SETTINGS, PROVIDER_SETTINGS } from "./fakeCore";
import { SETTINGS_READS } from "./reducer";
import {
  flushPromises,
  HUMAN,
  member,
  provider,
  providersChanged,
  ROOM_ID,
  roomDeleted,
  snapshot,
  summary,
} from "./testing";

const flush = flushPromises;
const OTHER_ID = "room-2";
let stops: (() => void)[] = [];

afterEach(() => {
  for (const stop of stops) {
    stop();
  }
  stops = [];
});

/** Starts a controller that shows the room `ROOM_ID`, with a second room `OTHER_ID`. */
async function started() {
  const core = new FakeCore();
  const controller = createCoreController(core.api);
  stops.push(controller.start());
  core.listen();
  await flush();
  core.resolve("appInfo", INFO);
  core.resolve("listProviders", [provider("a")]);
  core.resolve("listRooms", [summary(), summary({ id: OTHER_ID, name: "Other" })]);
  await flush();
  core.resolve("getRoom", snapshot([HUMAN, member("impl")]));
  core.resolve("readMessages", []);
  await flush();
  return { core, controller };
}

describe("the reads of the settings groups", () => {
  test("the start reads only the room defaults; the settings page reads each one", async () => {
    const { core, controller } = await started();
    const names = [
      "getProviderSettings",
      "getRoomDefaults",
      "getNotificationSettings",
      "getDataInfo",
    ];
    // The wizard needs the room defaults (design-m4 9).
    expect(core.log.filter((step) => names.includes(step))).toEqual(["getRoomDefaults"]);
    for (const read of SETTINGS_READS) {
      expect(controller.getState()[read]).toEqual(
        read === "roomDefaults" ? DEFAULT_ROOM_SETTINGS : null,
      );
    }
    controller.openSettings();
    await flush();
    expect(core.log.filter((step) => names.includes(step)).sort()).toEqual(
      [...names, "getRoomDefaults"].sort(),
    );
    const state = controller.getState();
    expect(state.providerSettings).toEqual(PROVIDER_SETTINGS);
    expect(state.roomDefaults).toEqual(DEFAULT_ROOM_SETTINGS);
    expect(state.notificationSettings).toEqual(NOTIFICATION_SETTINGS);
    expect(state.dataInfo).toEqual(DATA_INFO);
  });

  test("a failed read sets its own error; reload reads only that part again", async () => {
    const { core, controller } = await started();
    core.manual("getDataInfo");
    controller.openSettings();
    await flush();
    core.reject("getDataInfo", { kind: "unavailable", message: "not built" });
    await flush();
    const state = controller.getState();
    expect(state.settingsErrors.dataInfo).toEqual(new CoreError("unavailable", "not built"));
    expect(state.settingsErrors.roomDefaults).toBeNull();
    expect(state.readErrors.agentDefaults).toBeNull();
    const count = (name: string) => core.log.filter((step) => step === name).length;
    const roomDefaultReads = count("getRoomDefaults");
    const reload = controller.reload();
    expect(core.calls("getDataInfo")).toHaveLength(1);
    core.resolve("getDataInfo", DATA_INFO);
    await reload;
    expect(controller.getState().dataInfo).toEqual(DATA_INFO);
    expect(controller.getState().settingsErrors.dataInfo).toBeNull();
    expect(count("getRoomDefaults")).toBe(roomDefaultReads);
  });

  test("a resync reads them again only while the settings page shows", async () => {
    const { core, controller } = await started();
    const count = () => core.log.filter((step) => step === "getDataInfo").length;
    void controller.resync();
    await flush();
    expect(count()).toBe(0);
    controller.openSettings();
    await flush();
    expect(count()).toBe(1);
    void controller.resync();
    await flush();
    expect(count()).toBe(2);
  });

  test("each resync reads the room defaults, also with no settings page", async () => {
    const { core, controller } = await started();
    const count = () => core.log.filter((step) => step === "getRoomDefaults").length;
    expect(count()).toBe(1);
    void controller.resync();
    await flush();
    expect(count()).toBe(2);
    controller.openSettings();
    await flush();
    expect(count()).toBe(3);
    // On the settings page, one read of each part.
    void controller.resync();
    await flush();
    expect(count()).toBe(4);
  });

  test("a failed read of the room defaults at the start goes to settingsErrors only", async () => {
    const core = new FakeCore();
    core.manual("getRoomDefaults");
    const controller = createCoreController(core.api);
    stops.push(controller.start());
    core.listen();
    await flush();
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [summary()]);
    core.reject("getRoomDefaults", { kind: "database", message: "locked" });
    await flush();
    const state = controller.getState();
    expect(state.roomDefaults).toBeNull();
    expect(state.settingsErrors.roomDefaults).toEqual(new CoreError("database", "locked"));
    for (const error of Object.values(state.readErrors)) {
      expect(error).toBeNull();
    }
    // Reload reads it again.
    const reload = controller.reload();
    expect(core.calls("getRoomDefaults")).toHaveLength(1);
    core.resolve("getRoomDefaults", DEFAULT_ROOM_SETTINGS);
    await reload;
    expect(controller.getState().roomDefaults).toEqual(DEFAULT_ROOM_SETTINGS);
    expect(controller.getState().settingsErrors.roomDefaults).toBeNull();
  });

  test("of two reads, the later one wins", async () => {
    const { core, controller } = await started();
    core.manual("getRoomDefaults");
    controller.openSettings();
    void controller.resync();
    await flush();
    // The start read answered at once. The settings page and the resync wait.
    expect(core.calls("getRoomDefaults")).toHaveLength(2);
    const newer = { ...DEFAULT_ROOM_SETTINGS, depthCap: DEFAULT_ROOM_SETTINGS.depthCap + 1 };
    core.resolveAt("getRoomDefaults", 1, newer);
    await flush();
    core.resolve("getRoomDefaults", DEFAULT_ROOM_SETTINGS);
    await flush();
    expect(controller.getState().roomDefaults).toEqual(newer);
  });
});

describe("the saves and the calls of M4", () => {
  test("each save writes, then reads the value of the core again", async () => {
    const { core, controller } = await started();
    controller.openSettings();
    await flush();
    const reads = (name: string) => core.log.filter((step) => step === name).length;

    const rooms = { ...DEFAULT_ROOM_SETTINGS, depthCap: DEFAULT_ROOM_SETTINGS.depthCap + 2 };
    const saveRooms = controller.saveRoomDefaults(rooms);
    expect(core.calls("setRoomDefaults")).toEqual([[rooms]]);
    core.resolve("setRoomDefaults", undefined);
    await saveRooms;
    // The start, the settings page and the save.
    expect(reads("getRoomDefaults")).toBe(3);

    const notifications = { ...NOTIFICATION_SETTINGS, quiet: true };
    const saveNotifications = controller.saveNotificationSettings(notifications);
    expect(core.calls("setNotificationSettings")).toEqual([[notifications]]);
    core.resolve("setNotificationSettings", undefined);
    await saveNotifications;
    expect(reads("getNotificationSettings")).toBe(2);
  });

  test("a refused save rejects with a CoreError and reads nothing", async () => {
    const { core, controller } = await started();
    controller.openSettings();
    await flush();
    const save = controller.saveRoomDefaults(DEFAULT_ROOM_SETTINGS);
    core.reject("setRoomDefaults", { kind: "invalid", message: "max hops out of range" });
    await expect(save).rejects.toEqual(new CoreError("invalid", "max hops out of range"));
    // The start and the settings page.
    expect(core.log.filter((step) => step === "getRoomDefaults")).toHaveLength(2);
  });

  test("the provider settings save replaces the statuses with its answer", async () => {
    const { core, controller } = await started();
    controller.openSettings();
    await flush();
    const settings = { apiKeyFallback: { a: true } };
    const save = controller.saveProviderSettings(settings);
    expect(core.calls("setProviderSettings")).toEqual([[settings]]);
    // As at a read of the providers, an event during the call waits, and
    // comes after the answer.
    const event = [provider("a", { catalogNote: "event" })];
    core.emit(providersChanged(event));
    expect(controller.getState().providers).toEqual([provider("a")]);
    const seen: unknown[] = [];
    controller.subscribe(() => seen.push(controller.getState().providers));
    const answer = [provider("a", { catalogNote: "answer" }), provider("b")];
    core.resolve("setProviderSettings", answer);
    await save;
    expect(seen).toContainEqual(answer);
    expect(controller.getState().providers).toEqual(event);
    expect(core.log.filter((step) => step === "getProviderSettings")).toHaveLength(2);
  });

  test("a provider settings save that fails still reads the settings again (issue 5.1)", async () => {
    // The core writes the setting, then the release of the key route does
    // not end in time (docs/design-m4.md, section 6.3): the setting is off,
    // and the command fails. The next toggle builds on the read value.
    const { core, controller } = await started();
    controller.openSettings();
    await flush();
    core.manual("getProviderSettings");
    const save = controller.saveProviderSettings({ apiKeyFallback: { a: false } });
    core.reject("setProviderSettings", {
      kind: "unavailable",
      message: "The setting is off. 1 agent did not confirm in time.",
    });
    await flush();
    core.resolve("getProviderSettings", { apiKeyFallback: { a: false } });
    await expect(save).rejects.toEqual(
      new CoreError("unavailable", "The setting is off. 1 agent did not confirm in time."),
    );
    expect(controller.getState().providerSettings).toEqual({ apiKeyFallback: { a: false } });
  });

  test("each other call goes to its command", async () => {
    const { core, controller } = await started();
    const choose = controller.chooseCliPath("a");
    expect(core.calls("chooseCliPath")).toEqual([["a"]]);
    core.resolve("chooseCliPath", "/bin/a");
    await expect(choose).resolves.toBeUndefined();
    const clear = controller.clearCliPath("a");
    core.resolve("clearCliPath", undefined);
    await clear;
    const notify = controller.sendTestNotification();
    core.reject("sendTestNotification", { kind: "unavailable", message: "not built" });
    await expect(notify).rejects.toEqual(new CoreError("unavailable", "not built"));
    const reveal = controller.revealDataDir("logs");
    expect(core.calls("revealDataDir")).toEqual([["logs"]]);
    core.resolve("revealDataDir", undefined);
    await reveal;
    const exported = controller.exportRoom(ROOM_ID, "json");
    expect(core.calls("exportRoom")).toEqual([[ROOM_ID, "json"]]);
    core.resolve("exportRoom", { path: "/out/room.json", bytes: 10 });
    await expect(exported).resolves.toEqual({ path: "/out/room.json", bytes: 10 });
    const cancelled = controller.exportRoom(ROOM_ID, "markdown");
    core.resolve("exportRoom", null);
    await expect(cancelled).resolves.toBeNull();
    const deleted = controller.deleteRoom(OTHER_ID);
    expect(core.calls("deleteRoom")).toEqual([[OTHER_ID]]);
    core.resolve("deleteRoom", undefined);
    await deleted;
    // The event removes the room, not the answer.
    expect(controller.getState().rooms[OTHER_ID]).toBeDefined();
  });
});

describe("room://deleted", () => {
  test("the deleted active room goes, and the controller reads the next room", async () => {
    const { core, controller } = await started();
    core.emit(roomDeleted(ROOM_ID));
    await flush();
    const state = controller.getState();
    expect(Object.keys(state.rooms)).toEqual([OTHER_ID]);
    expect(state.activeRoomId).toBe(OTHER_ID);
    expect(core.calls("getRoom")).toEqual([[OTHER_ID]]);
  });

  test("during a read of the rooms the event waits for the list", async () => {
    const { core, controller } = await started();
    void controller.resync();
    await flush();
    core.emit(roomDeleted(OTHER_ID));
    expect(controller.getState().rooms[OTHER_ID]).toBeDefined();
    // The list was read before the room was deleted.
    core.resolve("listRooms", [summary(), summary({ id: OTHER_ID, name: "Other" })]);
    core.resolve("getRoom", snapshot([HUMAN, member("impl")]));
    await flush();
    core.resolve("readMessages", []);
    await flush();
    expect(controller.getState().rooms[OTHER_ID]).toBeUndefined();
  });
});
