// The M4 glue of `RoomView` (docs/design-m4.md, sections 8.2, 8.3 and
// 14.3): the room actions get their calls for each room state, and the
// composer gets `roomRunning`.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { RoomState } from "../../bindings/RoomState";
import { DATA_PARTS, signalData } from "../../state/dataSignals";
import type { RoomCache } from "../../state/reducer";
import { HUMAN, member, messages, provider, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  NOT_TRUSTED_INDICATOR,
  TRUST_CHANGED,
  TRUST_LABEL,
  TRUST_UNKNOWN,
  TRUST_UNKNOWN_EXPLAINED,
} from "../trust/RepoTrust";
import { RoomView, type RoomViewProps, trustFolders } from "./RoomView";
import { fakeRoomCalls, resetSeen, seen } from "./testDoubles";

// This test checks the props that RoomView gives, not the output of the parts.
vi.mock("../timeline/Timeline", async () => ({
  Timeline: (await import("./testDoubles")).TimelineDouble,
}));
vi.mock("../composer/Composer", async () => ({
  Composer: (await import("./testDoubles")).ComposerDouble,
}));
vi.mock("../members/MembersPanel", async () => ({
  MembersPanel: (await import("./testDoubles")).MembersPanelDouble,
}));
vi.mock("../roomSettings/RoomSettings", async () => ({
  RoomSettings: (await import("./testDoubles")).RoomSettingsDouble,
}));
vi.mock("../roomSettings/RoomActions", async () => ({
  RoomActions: (await import("./testDoubles")).RoomActionsDouble,
}));

beforeEach(() => {
  resetSeen();
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const STATES: RoomState[] = ["running", "paused", "closed"];

function cache(): RoomCache {
  return {
    members: {
      human: HUMAN,
      impl: member("impl"),
      gone: member("gone", { removed: true }),
    },
    messages: messages(1, 3),
    activity: {},
    stale: false,
    events: [],
    eventsFromStart: true,
  };
}

function renderRoom(state: RoomState, change: Partial<RoomViewProps> = {}): RoomViewProps {
  const props: RoomViewProps = {
    summary: summary({ state }),
    room: cache(),
    providers: [provider("a")],
    messagesError: null,
    providersError: null,
    roomError: null,
    onLoadOlder: () => Promise.resolve(),
    onSend: () => Promise.resolve({ seq: 4, deliveredTo: ["impl"], toHuman: false }),
    onRetry: () => Promise.resolve(),
    onReload: () => Promise.resolve(),
    calls: fakeRoomCalls(),
    ...change,
  };
  render(<RoomView {...props} />);
  return props;
}

describe("the room actions (design-m4 8.2, 8.3)", () => {
  test.each(STATES)("a %s room mounts them with the room and each member", (state) => {
    renderRoom(state);
    expect(seen.roomActions?.room.state).toBe(state);
    // Also a removed member: its worktree stays on disk after a delete.
    expect(seen.roomActions?.members.map((item) => item.id)).toEqual(["human", "impl", "gone"]);
  });

  test("Export and Delete go to the calls of the room", async () => {
    const receipt = { path: "/out/room.md", bytes: 12 };
    const exportRoom = vi.fn(() => Promise.resolve(receipt));
    const deleteRoom = vi.fn(() => Promise.resolve());
    renderRoom("closed", { calls: fakeRoomCalls({ exportRoom, deleteRoom }) });
    await expect(seen.roomActions?.onExport("markdown")).resolves.toEqual(receipt);
    expect(exportRoom).toHaveBeenCalledWith("markdown");
    await seen.roomActions?.onDelete();
    expect(deleteRoom).toHaveBeenCalledTimes(1);
  });
});

describe("the composer (design-m4 7.1, 14.3)", () => {
  test.each(STATES)("a %s room gives roomRunning", (state) => {
    renderRoom(state);
    expect(seen.composer?.roomRunning).toBe(state === "running");
  });
});

describe("the folders of the trust (issue #370)", () => {
  test("the repository, then each other folder of an adopted session, each one time", () => {
    const members = {
      human: HUMAN,
      plain: member("plain"),
      here: member("here", { adopted: true, cwd: "/work/repo" }),
      b1: member("b1", { adopted: true, cwd: "/b" }),
      b2: member("b2", { adopted: true, cwd: "/b" }),
      a: member("a", { adopted: true, cwd: "/a" }),
      tree: member("tree", { adopted: true, cwd: "/c", worktreePath: "/c/.wt" }),
      gone: member("gone", { adopted: true, cwd: "/d", removed: true }),
    };
    expect(trustFolders("/work/repo", members)).toEqual([
      { path: "/work/repo", title: "Settings of the repository" },
      { path: "/a", title: "Settings of the folder of a" },
      { path: "/b", title: "Settings of the folder of b1, b2" },
    ]);
    expect(trustFolders(null, { human: HUMAN })).toEqual([]);
  });
});

describe("the trust state in the header (issue #444)", () => {
  const info = (path: string, root: string | null, trusted: boolean) => ({
    path,
    root,
    trusted,
    settings: [],
    instructions: [],
  });

  test("a trusted repository shows no trust text", async () => {
    const calls = fakeRoomCalls({
      getRepoTrust: vi.fn((path: string) => Promise.resolve(info(path, "/work/repo", true))),
    });
    await settle(() => renderRoom("running", { calls }));
    expect(screen.queryByText(NOT_TRUSTED_INDICATOR)).toBeNull();
    expect(screen.queryByText(TRUST_UNKNOWN)).toBeNull();
  });

  test("a folder with no root is not trusted, so the header shows the indicator", async () => {
    const calls = fakeRoomCalls({
      getRepoTrust: vi.fn((path: string) => Promise.resolve(info(path, null, false))),
    });
    await settle(() => renderRoom("running", { calls }));
    screen.getByText(NOT_TRUSTED_INDICATOR);
    expect(screen.queryByText(TRUST_UNKNOWN)).toBeNull();
  });

  test("a failed read shows its own text, and a later read in Room settings replaces it", async () => {
    let fail = true;
    const getRepoTrust = vi.fn((path: string) =>
      fail
        ? Promise.reject({ kind: "io", message: "the app cannot read the folder" })
        : Promise.resolve(info(path, "/work/repo", false)),
    );
    await settle(() => renderRoom("running", { calls: fakeRoomCalls({ getRepoTrust }) }));
    const unknown = screen.getByText(TRUST_UNKNOWN);
    expect(unknown.className).toBe("repo-trust-indicator");
    expect(unknown.title).toBe(TRUST_UNKNOWN_EXPLAINED);
    expect(screen.queryByText(NOT_TRUSTED_INDICATOR)).toBeNull();
    // Room settings shows the error and reads again.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Room settings" })));
    screen.getByText("the app cannot read the folder");
    fail = false;
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Read again" })));
    expect(screen.queryByText(TRUST_UNKNOWN)).toBeNull();
    screen.getByText(NOT_TRUSTED_INDICATOR);
  });
});

describe("the trust state in the header follows another screen (phone issue 1.3)", () => {
  test("data://changed with repo_trust, or a resync, reads each folder again", async () => {
    let trusted = false;
    const getRepoTrust = vi.fn((path: string) =>
      Promise.resolve({ path, root: "/work/repo", trusted, settings: [], instructions: [] }),
    );
    await settle(() => renderRoom("running", { calls: fakeRoomCalls({ getRepoTrust }) }));
    screen.getByText(NOT_TRUSTED_INDICATOR);
    const reads = getRepoTrust.mock.calls.length;
    // Another part: no read.
    await settle(() => signalData(["approval_rules"]));
    expect(getRepoTrust.mock.calls.length).toBe(reads);
    // A signal with no change of the trust: no "Trust changed".
    await settle(() => signalData(["repo_trust"]));
    expect(screen.queryByText(TRUST_CHANGED)).toBeNull();
    // Another screen trusts the repository.
    trusted = true;
    await settle(() => signalData(["repo_trust"]));
    expect(getRepoTrust.mock.calls.length).toBe(reads + 2);
    expect(screen.queryByText(NOT_TRUSTED_INDICATOR)).toBeNull();
    // A running agent keeps the rule of its start (review P3-B).
    screen.getByText(TRUST_CHANGED);
    // A resync (each part) after the trust went off again.
    trusted = false;
    await settle(() => signalData(DATA_PARTS));
    screen.getByText(NOT_TRUSTED_INDICATOR);
  });
});

describe("two panels on one root (issue #370, review P2-6)", () => {
  test("a change in one panel reaches the other panel and the header", async () => {
    let trusted = false;
    const read = (path: string) =>
      Promise.resolve({ path, root: "/work/repo", trusted, settings: [], instructions: [] });
    const calls = fakeRoomCalls({
      getRepoTrust: vi.fn(read),
      setRepoTrust: vi.fn((path: string, value: boolean) => {
        trusted = value;
        return read(path);
      }),
    });
    const room = cache();
    room.members = {
      ...room.members,
      sub: member("sub", { adopted: true, cwd: "/work/repo/sub" }),
    };
    await settle(() => renderRoom("running", { calls, room }));
    screen.getByText(NOT_TRUSTED_INDICATOR);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Room settings" })));
    const switches = screen.getAllByRole("checkbox", { name: TRUST_LABEL }) as HTMLInputElement[];
    expect(switches).toHaveLength(2);
    await settle(() => fireEvent.click(switches[0] as HTMLInputElement));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Trust" })));
    const after = screen.getAllByRole("checkbox", { name: TRUST_LABEL }) as HTMLInputElement[];
    expect(after.map((item) => item.checked)).toEqual([true, true]);
    expect(screen.queryByText(NOT_TRUSTED_INDICATOR)).toBeNull();
    screen.getByText(TRUST_CHANGED);
  });
});
