// @vitest-environment node
// The M3 parts of the controller (docs/design-m3.md, sections 7 and 13): the
// approvals with the hold of events, the resync after a missed event, an
// answer that the core refuses, the defaults and the new calls.

import { afterEach, describe, expect, test } from "vitest";
import { CoreError } from "../core/errors";
import { createCoreController } from "./controller";
import { AGENT_DEFAULTS, FakeCore, INFO } from "./fakeCore";
import {
  approval,
  approvalChanged,
  flushPromises,
  HUMAN,
  member,
  provider,
  ROOM_ID,
  snapshot,
  summary,
} from "./testing";

const flush = flushPromises;
let stops: (() => void)[] = [];

afterEach(() => {
  for (const stop of stops) {
    stop();
  }
  stops = [];
});

/** Starts a controller that shows one room. `list_approvals` waits for the test. */
async function started() {
  const core = new FakeCore();
  core.manual("listApprovals");
  const controller = createCoreController(core.api);
  stops.push(controller.start());
  core.listen();
  await flush();
  core.resolve("appInfo", INFO);
  core.resolve("listProviders", [provider("a")]);
  core.resolve("listRooms", [summary()]);
  await flush();
  core.resolve("getRoom", snapshot([HUMAN, member("impl", { state: "running" })]));
  core.resolve("readMessages", []);
  await flush();
  return { core, controller };
}

function ids(controller: ReturnType<typeof createCoreController>): string[] {
  return controller.getState().approvals.map((item) => item.id);
}

describe("approvals", () => {
  test("the start reads list_approvals after the listeners exist", async () => {
    const { core, controller } = await started();
    expect(core.log.indexOf("listening")).toBeLessThan(core.log.indexOf("listApprovals"));
    core.resolve("listApprovals", [approval("a")]);
    await flush();
    expect(ids(controller)).toEqual(["a"]);
  });

  test("an event during the read is held and applied after the list; an older one is dropped", async () => {
    const { core, controller } = await started();
    // The list was read after the request opened, and the close came during the read.
    core.emit(approvalChanged(approval("a", { state: "closed" })));
    core.emit(approvalChanged(approval("b", { createdAt: 200 })));
    await flush();
    expect(ids(controller)).toEqual([]);
    core.resolve("listApprovals", [approval("a")]);
    await flush();
    expect(ids(controller)).toEqual(["b"]);
  });

  test("a resync after a missed event rebuilds the tray from list_approvals", async () => {
    const { core, controller } = await started();
    core.resolve("listApprovals", [approval("a"), approval("b", { createdAt: 101 })]);
    await flush();
    // The close of `a` and the open of `c` are lost; the core then sends a resync.
    core.emit({ name: "core://resync", payload: { lost: 2 } });
    await flush();
    expect(core.calls("listApprovals")).toHaveLength(1);
    core.resolve("listApprovals", [
      approval("b", { createdAt: 101 }),
      approval("c", { createdAt: 102 }),
    ]);
    await flush();
    expect(ids(controller)).toEqual(["b", "c"]);
  });

  test("a failed read shows its error, and reload reads again", async () => {
    const { core, controller } = await started();
    core.reject("listApprovals", { kind: "database", message: "locked" });
    await flush();
    expect(controller.getState().readErrors.approvals?.kind).toBe("database");
    void controller.reload();
    await flush();
    core.resolve("listApprovals", [approval("a")]);
    await flush();
    expect(controller.getState().readErrors.approvals).toBeNull();
    expect(ids(controller)).toEqual(["a"]);
  });

  test("an answer goes to the core, and the event removes the row", async () => {
    const { core, controller } = await started();
    core.resolve("listApprovals", [approval("a")]);
    await flush();
    const answered = controller.answerApproval("a", { kind: "allow_once" });
    expect(core.calls("answerApproval")).toEqual([["a", { kind: "allow_once" }]]);
    // The UI removes nothing by itself.
    expect(ids(controller)).toEqual(["a"]);
    core.resolve("answerApproval", undefined);
    await expect(answered).resolves.toBeUndefined();
    core.emit(approvalChanged(approval("a", { state: "allowed" })));
    await flush();
    expect(ids(controller)).toEqual([]);
  });

  test("NotAnswerable while the request is still open: the list is read again and the row stays", async () => {
    const { core, controller } = await started();
    core.resolve("listApprovals", [approval("a")]);
    await flush();
    const answered = controller.answerApproval("a", { kind: "deny", reason: null });
    core.reject("answerApproval", { kind: "invalid", message: "the request is not answerable" });
    await flush();
    // The rejection waits for the list.
    expect(core.calls("listApprovals")).toHaveLength(1);
    core.resolve("listApprovals", [approval("a")]);
    await expect(answered).rejects.toEqual(
      new CoreError("invalid", "the request is not answerable"),
    );
    expect(ids(controller)).toEqual(["a"]);
  });

  test("an answer after the close: the list no longer holds the row", async () => {
    const { core, controller } = await started();
    core.resolve("listApprovals", [approval("a"), approval("b", { createdAt: 101 })]);
    await flush();
    const answered = controller.answerApproval("a", { kind: "always_allow", choice: "exact" });
    core.reject("answerApproval", {
      kind: "invalid",
      message: "this request ended before the answer",
    });
    await flush();
    core.resolve("listApprovals", [approval("b", { createdAt: 101 })]);
    await expect(answered).rejects.toBeInstanceOf(CoreError);
    expect(ids(controller)).toEqual(["b"]);
  });
});

describe("settings and the new calls", () => {
  test("the start reads the defaults, and the settings page reads them again", async () => {
    const { core, controller } = await started();
    expect(controller.getState().agentDefaults).toEqual(AGENT_DEFAULTS);
    core.manual("getAgentDefaults");
    controller.openSettings();
    expect(controller.getState().view).toBe("settings");
    const changed = { ...AGENT_DEFAULTS, compactThreshold: 60 };
    core.resolve("getAgentDefaults", changed);
    await flush();
    expect(controller.getState().agentDefaults).toEqual(changed);
    controller.closeSettings();
    expect(controller.getState().view).toBe("room");
  });

  test("Save writes the defaults and keeps the saved value", async () => {
    const { core, controller } = await started();
    const saved = { ...AGENT_DEFAULTS, permissionPreset: "ask" as const };
    const done = controller.saveAgentDefaults(saved, AGENT_DEFAULTS.permissionPreset);
    expect(core.calls("setAgentDefaults")).toEqual([[saved, AGENT_DEFAULTS.permissionPreset]]);
    core.resolve("setAgentDefaults", saved);
    await done;
    expect(controller.getState().agentDefaults).toEqual(saved);
  });

  test("a save that the core refuses with conflict reads the defaults again (phone issue 1.3)", async () => {
    const { core, controller } = await started();
    const elsewhere = { ...AGENT_DEFAULTS, permissionPreset: "ask" as const };
    const stale = { ...AGENT_DEFAULTS, permissionPreset: "full_auto" as const };
    core.manual("getAgentDefaults");
    const done = controller.saveAgentDefaults(stale, AGENT_DEFAULTS.permissionPreset);
    core.reject("setAgentDefaults", { kind: "conflict", message: "changed" });
    await flush();
    core.resolve("getAgentDefaults", elsewhere);
    await expect(done).rejects.toEqual(new CoreError("conflict", "changed"));
    expect(controller.getState().agentDefaults).toEqual(elsewhere);
  });

  test("each member call goes to its command and rejects with a CoreError", async () => {
    const { core, controller } = await started();
    const stop = controller.stopTurn("impl");
    expect(core.calls("stopTurn")).toEqual([["impl"]]);
    core.reject("stopTurn", { kind: "invalid", message: "no turn runs" });
    await expect(stop).rejects.toEqual(new CoreError("invalid", "no turn runs"));
    const compact = controller.compactMember("impl", "the plan");
    expect(core.calls("compactMember")).toEqual([["impl", "the plan"]]);
    core.resolve("compactMember", undefined);
    await expect(compact).resolves.toBeUndefined();
    const sessions = controller.listSessions(ROOM_ID, "a");
    expect(core.calls("listSessions")).toEqual([[ROOM_ID, "a"]]);
    core.resolve("listSessions", []);
    await expect(sessions).resolves.toEqual([]);
  });
});
