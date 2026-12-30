import { act, cleanup, renderHook } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import { CoreError } from "../core/errors";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import { READ_LIMIT } from "./controller";
import { type CommandName, FakeCore, INFO } from "./fakeCore";
import {
  activity,
  activityEvent,
  appended,
  member,
  memberChanged,
  message,
  messages,
  provider,
  providersChanged,
  ROOM_ID,
  snapshot,
  summary,
} from "./testing";
import { failOnConsoleErrors, settle, settled } from "./testingDom";
import { useCore } from "./useCore";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function renderCore(core: FakeCore) {
  return renderHook(() => useCore(core.api));
}

async function waitForCall(core: FakeCore, name: CommandName, count = 1): Promise<void> {
  await settle();
  expect(core.calls(name)).toHaveLength(count);
}

/** Starts the core with one room that has `list` as its messages. */
async function startWithRoom(core: FakeCore, list = messages(1, 3)) {
  const hook = renderCore(core);
  await settle(() => core.listen());
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [summary()]);
  });
  await waitForCall(core, "getRoom");
  await waitForCall(core, "readMessages");
  await settle(() => {
    core.resolve("getRoom", snapshot());
    core.resolve("readMessages", list);
  });
  await settled(() => expect(hook.result.current.state.room).not.toBeNull());
  return hook;
}

function seqs(hook: ReturnType<typeof renderCore>): number[] {
  return hook.result.current.state.room?.messages.map((item) => item.seq) ?? [];
}

describe("start", () => {
  test("it listens before it reads", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    expect(core.log).toEqual(["listen"]);
    // No command runs before the listeners exist.
    await Promise.resolve();
    expect(core.log).toEqual(["listen"]);

    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    expect(core.log.slice(0, 2)).toEqual(["listen", "listening"]);
    expect([...core.log.slice(2)].sort()).toEqual([
      "appInfo",
      "getAgentDefaults",
      // M4: the wizard needs the room defaults (docs/design-m4.md, section 9).
      "getRoomDefaults",
      "listApprovals",
      "listProviders",
      "listRooms",
      "listTemplates",
    ]);
    expect(core.calls("listProviders")).toEqual([[false]]);

    await settle(() => core.resolve("appInfo", INFO));
    await settled(() =>
      expect(hook.result.current.state.core).toEqual({ state: "ready", info: INFO }),
    );
  });

  test("it reads the snapshot and the messages of the first room", async () => {
    const core = new FakeCore();
    const hook = await startWithRoom(core);
    expect(core.calls("getRoom")).toEqual([]);
    expect(hook.result.current.state.activeRoomId).toBe(ROOM_ID);
    expect(seqs(hook)).toEqual([1, 2, 3]);
    expect(hook.result.current.state.providers).toEqual([provider("a")]);
  });

  test("with no room it reads no room", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    await settle(() => core.resolve("listRooms", []));
    await settled(() => expect(hook.result.current.state.roomsLoaded).toBe(true));
    expect(hook.result.current.state.activeRoomId).toBeNull();
    expect(core.log).not.toContain("getRoom");
  });

  test("an event that arrives during the read is not lost", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    await settle(() => core.resolve("listRooms", [summary()]));
    await waitForCall(core, "getRoom");
    await waitForCall(core, "readMessages");

    // The core commits message 3 and a member change, and sends the events
    // while the reads run. The read results are older than the events.
    await settle(() => {
      core.emit(appended(message(3)));
      core.emit(memberChanged(member("impl", { state: "running" })));
      core.emit(activityEvent(activity("impl", "turn_started")));
      core.emit(activityEvent(activity("impl", "text", { text: "Working" })));
    });
    expect(hook.result.current.state.room).toBeNull();

    await settle(() => {
      core.resolve("getRoom", snapshot());
      core.resolve("readMessages", messages(1, 2));
    });
    await settled(() => expect(seqs(hook)).toEqual([1, 2, 3]));
    const room = hook.result.current.state.room;
    expect(room?.members.impl?.state).toBe("running");
    expect(room?.activity.impl?.text).toBe("Working");
    expect(room?.stale).toBe(false);
  });

  test("an event during list_rooms is held, and the room read then has it", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    await settle(() => core.emit(appended(message(1))));
    await settle(() => core.resolve("listRooms", [summary()]));
    await waitForCall(core, "readMessages");
    await settle(() => {
      core.resolve("getRoom", snapshot());
      core.resolve("readMessages", messages(1, 1));
    });
    await settled(() => expect(seqs(hook)).toEqual([1]));
  });

  test("a providers event during the read wins over the read result", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "listProviders");
    await settle(() => core.emit(providersChanged([provider("new")])));
    await settle(() => core.resolve("listProviders", [provider("old")]));
    await settled(() => expect(hook.result.current.state.providers).toEqual([provider("new")]));
  });

  test("a slow read of the providers does not hold back the events of the room", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    await settle(() => core.resolve("listRooms", [summary()]));
    await waitForCall(core, "readMessages");
    await settle(() => {
      core.resolve("getRoom", snapshot());
      core.resolve("readMessages", messages(1, 1));
    });
    await settled(() => expect(seqs(hook)).toEqual([1]));
    // list_providers has not answered.
    expect(core.calls("listProviders")).toHaveLength(1);
    await settle(() => core.emit(appended(message(2))));
    expect(seqs(hook)).toEqual([1, 2]);
  });

  test("the window back to the front reads each snapshot again", async () => {
    const core = new FakeCore();
    await startWithRoom(core);
    await settle(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(core.calls("listProviders")).toEqual([[false]]);
    expect(core.calls("listRooms")).toEqual([[]]);
    expect(core.calls("getRoom")).toEqual([[ROOM_ID]]);
    // A focus event in the same burst asks again: one more read after these.
    await settle(() => {
      window.dispatchEvent(new Event("focus"));
    });
    expect(core.calls("getRoom")).toHaveLength(1);
    await settle(() => {
      core.resolve("listProviders", []);
      core.resolve("listRooms", [summary()]);
      core.resolve("getRoom", snapshot());
      core.resolve("readMessages", messages(1, 3));
    });
    expect(core.calls("getRoom")).toEqual([[ROOM_ID]]);
  });

  test("a hidden window reads nothing, and the unmount stops the listeners of the window", async () => {
    const core = new FakeCore();
    const hook = await startWithRoom(core);
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    await settle(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    visibility.mockRestore();
    expect(core.calls("getRoom")).toEqual([]);
    hook.unmount();
    await settle(() => {
      window.dispatchEvent(new Event("focus"));
    });
    expect(core.calls("getRoom")).toEqual([]);
  });

  test("in StrictMode: one set of reads, one active listener, and each event once", async () => {
    const core = new FakeCore();
    const hook = renderHook(() => useCore(core.api), { wrapper: StrictMode });
    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    expect(core.log.filter((step) => step === "listen")).toHaveLength(2);
    expect(core.activeListeners).toBe(1);
    expect(core.calls("appInfo")).toHaveLength(1);
    expect(core.calls("listProviders")).toHaveLength(1);
    expect(core.calls("listRooms")).toHaveLength(1);
    await settle(() => {
      core.resolve("appInfo", INFO);
      core.resolve("listRooms", [summary()]);
    });
    await waitForCall(core, "readMessages");
    expect(core.calls("getRoom")).toHaveLength(1);
    await settle(() => {
      core.resolve("getRoom", snapshot());
      core.resolve("readMessages", messages(1, 1));
    });
    await settled(() => expect(seqs(hook)).toEqual([1]));
    await settle(() => {
      core.emit(activityEvent(activity("impl", "text", { text: "a" })));
      core.emit(appended(message(2)));
    });
    expect(hook.result.current.state.room?.activity.impl?.text).toBe("a");
    expect(seqs(hook)).toEqual([1, 2]);
    hook.unmount();
    await settled(() => expect(core.unlistened).toBe(2));
  });

  test("it stops the listeners at unmount", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    hook.unmount();
    await settled(() => expect(core.unlistened).toBe(1));
  });
});

describe("a gap in seq", () => {
  test("a gap in the events held during the re-read starts a new read (P2-1)", async () => {
    const core = new FakeCore();
    const hook = await startWithRoom(core, messages(1, 2));
    await settle(() => core.emit(appended(message(5))));
    await waitForCall(core, "readMessages");
    // Events 6 and 7 are lost. Event 8 arrives during the read and is held.
    await settle(() => core.emit(appended(message(8))));
    await settle(() => core.resolve("readMessages", messages(3, 5)));
    await waitForCall(core, "readMessages");
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, 5, READ_LIMIT]]);
    await settle(() => core.resolve("readMessages", messages(6, 8)));
    await settled(() => expect(seqs(hook)).toEqual([1, 2, 3, 4, 5, 6, 7, 8]));
    expect(hook.result.current.state.room?.stale).toBe(false);
  });

  test("it reads the missing messages after the last seq and merges them", async () => {
    const core = new FakeCore();
    const hook = await startWithRoom(core, messages(1, 3));

    await settle(() => core.emit(appended(message(5))));
    await waitForCall(core, "readMessages");
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, 3, READ_LIMIT]]);
    expect(hook.result.current.state.room?.stale).toBe(true);

    // An event during the read is held, then applied after the merge.
    await settle(() => core.emit(appended(message(6))));
    await settle(() => core.resolve("readMessages", messages(4, 5)));
    await settled(() => expect(seqs(hook)).toEqual([1, 2, 3, 4, 5, 6]));
    expect(hook.result.current.state.room?.stale).toBe(false);
  });

  test("it reads again while a read returns the most messages", async () => {
    const core = new FakeCore();
    const hook = await startWithRoom(core, messages(1, 1));
    await settle(() => core.emit(appended(message(READ_LIMIT + 50))));
    await waitForCall(core, "readMessages");
    await settle(() => core.resolve("readMessages", messages(2, READ_LIMIT + 1)));
    await waitForCall(core, "readMessages");
    expect(core.calls("readMessages")).toEqual([[ROOM_ID, READ_LIMIT + 1, READ_LIMIT]]);
    await settle(() => core.resolve("readMessages", messages(READ_LIMIT + 2, READ_LIMIT + 50)));
    await settled(() => expect(seqs(hook)).toHaveLength(READ_LIMIT + 50));
    expect(hook.result.current.state.room?.stale).toBe(false);
  });

  test("a failed read keeps stale and the error, and reload reads again", async () => {
    const core = new FakeCore();
    const hook = await startWithRoom(core, messages(1, 3));
    await settle(() => core.emit(appended(message(5))));
    await waitForCall(core, "readMessages");
    await settle(() =>
      core.reject("readMessages", { kind: "unavailable", message: "the hub stopped" }),
    );
    await settled(() =>
      expect(hook.result.current.state.readErrors.messages?.message).toBe("the hub stopped"),
    );
    expect(hook.result.current.state.room?.stale).toBe(true);
    // Another gap does not start a read loop.
    await settle(() => core.emit(appended(message(6))));
    await Promise.resolve();
    expect(core.calls("readMessages")).toEqual([]);

    let done: Promise<void> = Promise.resolve();
    await settle(() => {
      done = hook.result.current.actions.reload();
    });
    await waitForCall(core, "readMessages");
    await settle(() => core.resolve("readMessages", messages(4, 6)));
    await act(() => done);
    expect(seqs(hook)).toEqual([1, 2, 3, 4, 5, 6]);
    expect(hook.result.current.state.readErrors.messages).toBeNull();
  });
});

describe("errors of the reads", () => {
  test("app_info fails: the core failed", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "appInfo");
    await settle(() => core.reject("appInfo", { kind: "startup", message: "disk full" }));
    await settled(() => expect(hook.result.current.state.core.state).toBe("failed"));
    const status = hook.result.current.state.core;
    expect(status.state === "failed" && status.error).toEqual(
      new CoreError("startup", "disk full"),
    );
  });

  test("the listeners fail: the core failed", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.failListen("listen not allowed"));
    await settled(() => expect(hook.result.current.state.core.state).toBe("failed"));
    expect(core.log).toEqual(["listen"]);
  });

  test("list_providers fails: the error is kept and the rooms still load", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "listProviders");
    await settle(() => {
      core.reject("listProviders", { kind: "internal", message: "probe failed" });
      core.resolve("listRooms", []);
    });
    await settled(() =>
      expect(hook.result.current.state.readErrors.providers?.message).toBe("probe failed"),
    );
    expect(hook.result.current.state.roomsLoaded).toBe(true);
  });

  test("list_rooms fails: the error is kept, and reload reads the rooms again", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    await settle(() => core.reject("listRooms", { kind: "database", message: "locked" }));
    await settled(() => expect(hook.result.current.state.readErrors.rooms?.kind).toBe("database"));
    expect(hook.result.current.state.roomsLoaded).toBe(false);

    await settle(() => void hook.result.current.actions.reload());
    await waitForCall(core, "listRooms");
    expect(hook.result.current.state.readErrors.rooms).toBeNull();
    await settle(() => core.resolve("listRooms", []));
    await settled(() => expect(hook.result.current.state.roomsLoaded).toBe(true));
  });

  test("get_room fails: the error is kept, and reload reads the room again", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    await settle(() => core.resolve("listRooms", [summary()]));
    await waitForCall(core, "getRoom");
    await settle(() => {
      core.reject("getRoom", { kind: "not_found", message: "no such room" });
      core.resolve("readMessages", []);
    });
    await settled(() => expect(hook.result.current.state.readErrors.room?.kind).toBe("not_found"));
    expect(hook.result.current.state.room).toBeNull();
    // No read loop.
    await Promise.resolve();
    expect(core.calls("getRoom")).toEqual([]);

    await settle(() => void hook.result.current.actions.reload());
    await waitForCall(core, "getRoom");
    await settle(() => {
      core.resolve("getRoom", snapshot());
      core.resolve("readMessages", messages(1, 2));
    });
    await settled(() => expect(seqs(hook)).toEqual([1, 2]));
    expect(hook.result.current.state.readErrors.room).toBeNull();
  });

  test("read_messages fails at the start: the room read fails", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    await settle(() => core.resolve("listRooms", [summary()]));
    await waitForCall(core, "readMessages");
    await settle(() => {
      core.resolve("getRoom", snapshot());
      core.reject("readMessages", "IPC failed");
    });
    await settled(() =>
      expect(hook.result.current.state.readErrors.room).toEqual(
        new CoreError("internal", "IPC failed"),
      ),
    );
  });
});

describe("actions", () => {
  test("createRoom shows the new room, then the events of the call", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    await settle(() => core.resolve("listRooms", []));
    await settled(() => expect(hook.result.current.state.roomsLoaded).toBe(true));

    const spec = {
      name: "Room",
      brief: "",
      repoPath: "/work/repo",
      agents: [],
      baseBranch: null,
      settings: DEFAULT_ROOM_SETTINGS,
      moderator: null,
      fullAuto: false,
    };
    let created: Promise<unknown> = Promise.resolve();
    await settle(() => {
      created = hook.result.current.actions.createRoom(spec);
    });
    expect(core.calls("createRoom")).toEqual([[spec]]);
    await settle(() => {
      core.emit({ name: "room://changed", payload: summary() });
      core.emit(memberChanged(member("impl", { state: "starting" })));
    });
    await settle(() => core.resolve("createRoom", snapshot([member("impl", { state: "idle" })])));
    await act(() => created);
    const state = hook.result.current.state;
    expect(state.activeRoomId).toBe(ROOM_ID);
    // The event was sent after the snapshot of the reply was made, so it wins.
    expect(state.room?.members.impl?.state).toBe("starting");
    expect(state.room?.messages).toEqual([]);
    // The room is in the state: no second read of the room.
    expect(core.log).not.toContain("getRoom");
  });

  test("createRoom rejects with the CoreError of the command", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await settle(() => core.listen());
    let created: Promise<unknown> = Promise.resolve();
    await settle(() => {
      created = hook.result.current.actions.createRoom({
        fullAuto: false,
        name: "Room",
        brief: "",
        repoPath: "/x",
        agents: [],
        baseBranch: null,
        settings: DEFAULT_ROOM_SETTINGS,
        moderator: null,
      });
    });
    // Handle the rejection before it occurs, so that it is never unhandled.
    const refused = expect(created).rejects.toEqual(new CoreError("invalid", "bad name"));
    await settle(() => core.reject("createRoom", { kind: "invalid", message: "bad name" }));
    await refused;
    expect(hook.result.current.state.activeRoomId).toBeNull();
  });

  test("postMessage posts to the active room and rejects with the CoreError", async () => {
    const core = new FakeCore();
    const hook = await startWithRoom(core);
    const draft = { to: ["impl"], body: "Go", kind: null, replyTo: null, urgent: false };

    const sent = hook.result.current.actions.postMessage(draft);
    expect(core.calls("postMessage")).toEqual([[ROOM_ID, draft]]);
    const receipt = {
      seq: 4,
      deliveredTo: ["impl"],
      toHuman: false,
      waiting: null,
      noticeSeq: null,
    };
    core.resolve("postMessage", receipt);
    await expect(sent).resolves.toEqual(receipt);

    const refused = hook.result.current.actions.postMessage(draft);
    core.reject("postMessage", { kind: "invalid", message: "unknown member" });
    await expect(refused).rejects.toEqual(new CoreError("invalid", "unknown member"));
  });

  test("postMessage with no room rejects and calls nothing", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    await expect(
      hook.result.current.actions.postMessage({
        to: [],
        body: "x",
        kind: null,
        replyTo: null,
        urgent: false,
      }),
    ).rejects.toMatchObject({ kind: "invalid" });
    expect(core.log).not.toContain("postMessage");
  });

  test("retryMember calls the command and rejects with the CoreError", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    const retried = hook.result.current.actions.retryMember("impl");
    expect(core.calls("retryMember")).toEqual([["impl"]]);
    core.resolve("retryMember", undefined);
    await expect(retried).resolves.toBeUndefined();

    const refused = hook.result.current.actions.retryMember("impl");
    core.reject("retryMember", { kind: "unavailable", message: "stopped" });
    await expect(refused).rejects.toEqual(new CoreError("unavailable", "stopped"));
  });

  test("refreshProviders reads with refresh and sets the providers", async () => {
    const core = new FakeCore();
    const hook = renderCore(core);
    let refreshed: Promise<void> = Promise.resolve();
    await settle(() => {
      refreshed = hook.result.current.actions.refreshProviders();
    });
    expect(core.calls("listProviders")).toEqual([[true]]);
    await settle(() => core.resolve("listProviders", [provider("b")]));
    await act(() => refreshed);
    expect(hook.result.current.state.providers).toEqual([provider("b")]);

    await settle(() => {
      refreshed = hook.result.current.actions.refreshProviders();
    });
    const refused = expect(refreshed).rejects.toEqual(new CoreError("io", "no shell"));
    await settle(() => core.reject("listProviders", { kind: "io", message: "no shell" }));
    await refused;
  });
});
