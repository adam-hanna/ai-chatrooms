// @vitest-environment node
// The M3 parts of the controller (docs/design-m3.md, sections 7 and 13): the
// approvals with the hold of events, the resync after a missed event, an
// answer that the core refuses, the transcript reads, the defaults and the
// new calls.

import { afterEach, describe, expect, test } from "vitest";
import { CoreError } from "../core/errors";
import { createCoreController, TRANSCRIPT_LIMIT } from "./controller";
import { AGENT_DEFAULTS, FakeCore, INFO } from "./fakeCore";
import {
  approval,
  approvalChanged,
  flushPromises,
  HUMAN,
  member,
  memberChanged,
  provider,
  ROOM_ID,
  snapshot,
  summary,
  turns,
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
    const answered = controller.answerApproval("a", { kind: "always_allow" });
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

describe("the transcript", () => {
  test("opens, reads the last page, and reads it again when the member leaves its turn", async () => {
    const { core, controller } = await started();
    controller.openTranscript("impl");
    expect(core.calls("readTranscript")).toEqual([["impl", null, TRANSCRIPT_LIMIT]]);
    core.resolve("readTranscript", turns(1, 2));
    await flush();
    expect(controller.getState().transcript?.turns.map((item) => item.id)).toEqual(["t1", "t2"]);
    // needs_approval is still in the turn: no read.
    core.emit(memberChanged(member("impl", { state: "needs_approval" })));
    await flush();
    expect(core.calls("readTranscript")).toEqual([]);
    core.emit(memberChanged(member("impl", { state: "idle" })));
    await flush();
    expect(core.calls("readTranscript")).toEqual([["impl", null, TRANSCRIPT_LIMIT]]);
    core.resolve("readTranscript", turns(1, 3));
    await flush();
    expect(controller.getState().transcript?.turns.map((item) => item.id)).toEqual([
      "t1",
      "t2",
      "t3",
    ]);
  });

  test("Load older reads the page before the first turn", async () => {
    const { core, controller } = await started();
    controller.openTranscript("impl");
    core.resolve("readTranscript", turns(51, 100));
    await flush();
    expect(controller.getState().transcript?.fromStart).toBe(false);
    const older = controller.loadOlderTurns();
    expect(core.calls("readTranscript")).toEqual([["impl", "t51", TRANSCRIPT_LIMIT]]);
    core.resolve("readTranscript", turns(40, 50));
    await older;
    const transcript = controller.getState().transcript;
    expect(transcript?.turns[0]?.id).toBe("t40");
    expect(transcript?.fromStart).toBe(true);
  });

  test("a page that comes after the drawer closed is dropped, and so is its error", async () => {
    const { core, controller } = await started();
    controller.openTranscript("impl");
    controller.closeTranscript();
    core.reject("readTranscript", { kind: "internal", message: "late" });
    await flush();
    expect(controller.getState().transcript).toBeNull();
    expect(controller.getState().readErrors.transcript).toBeNull();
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
    const done = controller.saveAgentDefaults(saved);
    expect(core.calls("setAgentDefaults")).toEqual([[saved]]);
    core.resolve("setAgentDefaults", saved);
    await done;
    expect(controller.getState().agentDefaults).toEqual(saved);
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
