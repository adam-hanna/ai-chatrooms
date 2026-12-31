import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import type { NewRoom } from "./bindings/NewRoom";
import type { TemplateSummary } from "./bindings/TemplateSummary";
import { COMMANDS } from "./core/commands";
import { EVENTS } from "./core/events";
import { resetSeen, seen, timelineSeqs } from "./features/room/testDoubles";
import { DEFAULT_ROOM_SETTINGS } from "./features/roomSettings/limits";
import { ROOM_EVENTS_LIMIT } from "./state/controller";
import { AGENT_DEFAULTS, type CommandName, FakeCore, INFO } from "./state/fakeCore";
import { RoomInFrontContext, type TellRoomInFront } from "./state/roomInFront";
import {
  appended,
  approval,
  approvalChanged,
  flushPromises,
  HUMAN,
  member,
  message,
  messages,
  provider,
  ROOM_ID,
  roomChanged as roomChangedEvent,
  snapshot,
  summary,
} from "./state/testing";
import { failOnConsoleErrors, settle, settled, settledScreen } from "./state/testingDom";

// The shell tests check the props that the parts get, not their output. The
// issues of the parts change them with no change to this file (design 8.4,
// docs/design-m2.md 11.5). The sidebar is a part of this issue and is real.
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
  // The hook stops its listeners in a promise callback after the unmount. Let
  // it run before the mocks go away.
  await flushPromises();
  clearMocks();
});

const SPEC: NewRoom = {
  fullAuto: false,
  name: "Review loop",
  brief: "",
  repoPath: "/work/repo",
  baseBranch: null,
  settings: DEFAULT_ROOM_SETTINGS,
  agents: [],
  moderator: null,
};

const TEMPLATE: TemplateSummary = { id: "t-1", name: "Loop", agentCount: 2, brief: "" };

/** The first screen that the wizard double got (`initialView`, design-m2 11.5). */
function wizardStart(): string | undefined {
  return seen.wizard?.initialView;
}

function element(value: HTMLElement | null | undefined): HTMLElement {
  if (value === null || value === undefined) {
    throw new Error("the element does not exist");
  }
  return value;
}

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

/** Starts the app on a fake core that is ready and has the given rooms. */
async function startApp(rooms = [summary()], tell: TellRoomInFront | null = null) {
  const core = new FakeCore();
  render(
    <RoomInFrontContext.Provider value={tell}>
      <App api={core.api} />
    </RoomInFrontContext.Provider>,
  );
  await settle(() => core.listen());
  // Phone issue 1.3: a person is at the window (an input in the last 2
  // minutes), so the shown room is marked read.
  fireEvent.pointerDown(window);
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a"), provider("b")]);
    core.resolve("listRooms", rooms);
  });
  return core;
}

async function showRoom(core: FakeCore, list = messages(1, 2)): Promise<void> {
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", snapshot([HUMAN, member("impl"), member("rev")]));
    core.resolve("readMessages", list);
  });
  (await settledScreen()).getByRole("heading", { name: "Review loop" });
}

describe("the shell", () => {
  test("shows the startup, then the product name from app_info", async () => {
    const core = new FakeCore();
    render(<App api={core.api} />);
    expect(screen.getByRole("status").textContent).toBe("Starting the core…");
    await settle(() => core.listen());
    await waitForCall(core, "appInfo");
    await settle(() => core.resolve("appInfo", INFO));
    expect((await settledScreen()).getByText("Test App")).toBeTruthy();
    expect(screen.getByRole("status").textContent).toBe("Reading the rooms…");
  });

  test("shows the error when the core did not start", async () => {
    const core = new FakeCore();
    render(<App api={core.api} />);
    await settle(() => core.listen());
    await waitForCall(core, "appInfo");
    await settle(() =>
      core.reject("appInfo", { kind: "startup", message: "disk full at /Users/someone/data" }),
    );
    const alert = (await settledScreen()).getByRole("alert");
    expect(alert.textContent).toContain("The core did not start");
    // A home directory shows as ~ (issue #147).
    expect(alert.textContent).toContain("disk full at ~/data");
    expect(alert.textContent).not.toContain("someone");
  });

  test("a failed read of the rooms shows its error and Try again reads again", async () => {
    const core = new FakeCore();
    render(<App api={core.api} />);
    await settle(() => core.listen());
    await waitForCall(core, "listRooms");
    await settle(() => {
      core.resolve("appInfo", INFO);
      core.reject("listRooms", { kind: "database", message: "/home/someone/db is locked" });
    });
    const alert = (await settledScreen()).getByRole("alert");
    expect(alert.textContent).toContain("The rooms could not be read.");
    expect(alert.textContent).toContain("~/db is locked");
    expect(alert.textContent).not.toContain("someone");
    fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    await waitForCall(core, "listRooms");
    expect(screen.getByRole("status").textContent).toBe("Reading the rooms…");
  });

  test("a failed read of the room shows its error", async () => {
    const core = await startApp();
    await waitForCall(core, "getRoom");
    await settle(() => {
      core.reject("getRoom", { kind: "not_found", message: "no such room" });
      core.resolve("readMessages", []);
    });
    const alert = (await settledScreen()).getByRole("alert");
    expect(alert.textContent).toContain("The room could not be read.");
    expect(within(alert).getByRole("button", { name: "Try again" })).toBeTruthy();
  });
});

describe("no room", () => {
  test("opens the wizard with the providers and the templates", async () => {
    const core = await startApp([]);
    await settled(() => expect(seen.wizard).not.toBeNull());
    expect(seen.wizard?.providers.map((item) => item.id)).toEqual(["a", "b"]);
    // One read at start (for the members panel), one when the wizard opens.
    expect(core.answered.listTemplates).toEqual([[], []]);
    expect(seen.wizard?.templates).toEqual([]);
    expect(screen.getByRole("navigation", { name: "Rooms" }).textContent).toContain(
      "No rooms yet.",
    );
  });

  test("the wizard creates the room, and the app then shows it", async () => {
    const core = await startApp([]);
    await settled(() => expect(seen.wizard).not.toBeNull());
    let created: Promise<void> | undefined;
    await settle(() => {
      created = seen.wizard?.onCreate(SPEC);
    });
    expect(core.calls("createRoom")).toEqual([[SPEC]]);
    await settle(() =>
      core.resolve("createRoom", snapshot([HUMAN, member("impl"), member("rev")])),
    );
    await expect(created).resolves.toBeUndefined();
    const heading = (await settledScreen()).getByRole("heading", { name: "Review loop" });
    expect(document.activeElement).toBe(heading);
    expect(screen.queryByTestId("wizard-double")).toBeNull();
    expect(core.log).not.toContain("getRoom");
  });

  test("a refused room rejects onCreate with the CoreError, and the wizard stays", async () => {
    const core = await startApp([]);
    await settled(() => expect(seen.wizard).not.toBeNull());
    let created: Promise<void> | undefined;
    await settle(() => {
      created = seen.wizard?.onCreate(SPEC);
      created?.catch(() => undefined);
    });
    await settle(() =>
      core.reject("createRoom", { kind: "invalid", message: "/missing does not exist" }),
    );
    await expect(created).rejects.toMatchObject({
      kind: "invalid",
      message: "/missing does not exist",
    });
    expect(screen.getByTestId("wizard-double")).toBeTruthy();
  });

  test("Cancel with no room shows New room, which opens the wizard again", async () => {
    await startApp([]);
    await settled(() => expect(seen.wizard).not.toBeNull());
    await settle(() => seen.wizard?.onCancel());
    expect(screen.queryByTestId("wizard-double")).toBeNull();
    const main = within(element(screen.getByRole("main")));
    await settle(() => fireEvent.click(main.getByRole("button", { name: "New room" })));
    expect(screen.getByTestId("wizard-double")).toBeTruthy();
  });

  test("a failed read of the templates shows above the wizard, and Try again reads again", async () => {
    const core = new FakeCore();
    core.manual("listTemplates");
    render(<App api={core.api} />);
    await settle(() => core.listen());
    await settle(() => {
      core.resolve("appInfo", INFO);
      core.resolve("listProviders", [provider("a")]);
      core.resolve("listRooms", []);
    });
    await settle(() => core.reject("listTemplates", { kind: "database", message: "locked" }));
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("The templates could not be read: locked");
    await settle(() => fireEvent.click(within(alert).getByRole("button", { name: "Try again" })));
    await settle(() => core.resolve("listTemplates", [TEMPLATE]));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(seen.wizard?.templates).toEqual([TEMPLATE]);
  });
});

describe("several rooms", () => {
  const second = summary({ id: "room-2", name: "Second room", createdAt: 2 });
  const secondSnapshot = {
    room: second,
    members: [{ ...HUMAN, roomId: "room-2" }, member("impl-2", { roomId: "room-2" })],
  };

  function rows(): string[] {
    const nav = within(screen.getByRole("navigation", { name: "Rooms" }));
    return nav.getAllByRole("listitem").map((item) => item.textContent ?? "");
  }

  test("the sidebar shows each room; a click switches the room and drops the old cache", async () => {
    const core = await startApp([second, summary()]);
    await showRoom(core);
    expect(rows().map((row) => row.split(",")[0])).toEqual(["Review loop", "Second room"]);
    const nav = within(screen.getByRole("navigation", { name: "Rooms" }));
    expect(nav.getByRole("button", { name: /^Review loop/ }).getAttribute("aria-current")).toBe(
      "page",
    );

    await settle(() => fireEvent.click(nav.getByRole("button", { name: /^Second room/ })));
    // The cache of the first room is gone: the app reads the new room.
    expect(screen.getByRole("status").textContent).toBe("Reading the room…");
    expect(core.calls("getRoom")).toEqual([["room-2"]]);
    expect(core.calls("readMessages")).toEqual([["room-2", null, null]]);
    expect(core.answered.readRoomEvents?.at(-1)).toEqual(["room-2", null, null, ROOM_EVENTS_LIMIT]);
    await settle(() => {
      core.resolve("getRoom", secondSnapshot);
      core.resolve("readMessages", [message(1, { roomId: "room-2" })]);
    });
    expect((await settledScreen()).getByRole("heading", { name: "Second room" })).toBeTruthy();
    expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Second room" }));
    expect(timelineSeqs()).toEqual([1]);
    expect(nav.getByRole("button", { name: /^Second room/ }).getAttribute("aria-current")).toBe(
      "page",
    );
  });

  test("a message of another room raises its unread count; the shown room is marked read", async () => {
    const core = await startApp([summary(), second]);
    await showRoom(core);
    // The room shows: the app marks its last message as read.
    await settled(() => expect(core.answered.markRoomRead).toEqual([[ROOM_ID, 2]]));
    await settle(() => {
      core.emit(appended(message(1, { roomId: "room-2" })));
      core.emit(appended(message(2, { roomId: "room-2" })));
    });
    const nav = within(screen.getByRole("navigation", { name: "Rooms" }));
    const row = nav.getByRole("button", { name: /^Second room/ });
    expect(within(row).getByTestId("unread").textContent).toBe(", 2 unread");
    // The cache of the shown room did not change.
    expect(timelineSeqs()).toEqual([1, 2]);
    // The core moves the read seq: the count goes.
    await settle(() => core.emit(roomChangedEvent({ ...second, lastSeq: 2, readSeq: 2 })));
    expect(within(row).queryByTestId("unread")).toBeNull();
  });

  test("Templates and New room open the wizard; Cancel shows the room again", async () => {
    const core = await startApp();
    await showRoom(core);
    const nav = within(screen.getByRole("navigation", { name: "Rooms" }));
    await settle(() => fireEvent.click(nav.getByRole("button", { name: "Templates" })));
    expect(screen.getByTestId("wizard-double")).toBeTruthy();
    expect(wizardStart()).toBe("templates");
    // One read at start, one when the wizard opens.
    expect(core.answered.listTemplates).toHaveLength(2);
    // No row is current while the wizard shows.
    expect(
      nav.getByRole("button", { name: /^Review loop/ }).getAttribute("aria-current"),
    ).toBeNull();
    await settle(() => seen.wizard?.onCancel());
    expect(screen.getByRole("heading", { name: "Review loop" })).toBeTruthy();
    await settle(() => fireEvent.click(nav.getByRole("button", { name: "New room" })));
    expect(screen.getByTestId("wizard-double")).toBeTruthy();
    expect(wizardStart()).toBe("room");
    // A click on the row shows the room again, with no new read.
    await settle(() => fireEvent.click(nav.getByRole("button", { name: /^Review loop/ })));
    expect(screen.getByRole("heading", { name: "Review loop" })).toBeTruthy();
    expect(core.calls("getRoom")).toEqual([]);
  });

  test("the room calls go to the core with the ID of the room", async () => {
    const core = await startApp();
    await showRoom(core);
    const header = within(
      element(screen.getByRole("heading", { name: "Review loop" }).closest("header")),
    );
    await settle(() => fireEvent.click(header.getByRole("button", { name: "Pause" })));
    expect(core.calls("setRoomState")).toEqual([[ROOM_ID, "pause"]]);
    void seen.timeline?.onContinue(7).catch(() => undefined);
    void seen.members?.onSaveTemplate("Loop", false).catch(() => undefined);
    void seen.members?.onRemove("impl").catch(() => undefined);
    await settle();
    expect(core.calls("continueMessage")).toEqual([[ROOM_ID, 7]]);
    expect(core.calls("roomTemplate")).toEqual([[ROOM_ID]]);
    expect(core.calls("removeMember")).toEqual([["impl"]]);
    // RoomView reads the repository of the room once.
    expect(core.calls("inspectRepo")).toEqual([["/work/repo"]]);
  });
});

describe("a room", () => {
  test("core://resync reads again; a failed read shows Read again, which reads again", async () => {
    const core = await startApp();
    await showRoom(core);
    await settle(() => core.emit({ name: EVENTS.coreResync, payload: { lost: 4 } }));
    expect(core.calls("getRoom")).toHaveLength(1);
    await settle(() => {
      core.resolve("listProviders", [provider("a"), provider("b")]);
      core.resolve("listRooms", [summary()]);
      core.reject("getRoom", { kind: "unavailable", message: "the hub stopped" });
      core.resolve("readMessages", messages(1, 2));
    });
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("The room could not be read again");
    // The room stays on the screen.
    expect(screen.getByRole("heading", { name: "Review loop" })).toBeTruthy();
    await settle(() => fireEvent.click(within(alert).getByRole("button", { name: "Read again" })));
    expect(core.calls("getRoom")).toHaveLength(1);
    await settle(() => {
      core.resolve(
        "getRoom",
        snapshot([HUMAN, member("impl", { state: "running" }), member("rev")]),
      );
      core.resolve("readMessages", messages(1, 3));
    });
    expect(screen.queryByRole("alert")).toBeNull();
    expect(timelineSeqs()).toEqual([1, 2, 3]);
    expect(seen.members?.members.find((item) => item.id === "impl")?.state).toBe("running");
  });

  test("a failed list_rooms of a resync shows Read again in the room, which reads the rooms again", async () => {
    const core = await startApp();
    await showRoom(core);
    await settle(() => core.emit({ name: EVENTS.coreResync, payload: { lost: 1 } }));
    await settle(() => {
      core.resolve("listProviders", [provider("a"), provider("b")]);
      core.reject("listRooms", { kind: "database", message: "locked" });
      core.resolve("getRoom", snapshot([HUMAN, member("impl"), member("rev")]));
      core.resolve("readMessages", messages(1, 2));
    });
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("The room could not be read again");
    expect(alert.textContent).toContain("locked");
    await settle(() => fireEvent.click(within(alert).getByRole("button", { name: "Read again" })));
    expect(core.calls("listRooms")).toEqual([[]]);
    await settle(() => core.resolve("listRooms", [summary()]));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("shows the room with the timeline, the composer and the members", async () => {
    const core = await startApp();
    await showRoom(core);
    const header = within(
      element(screen.getByRole("heading", { name: "Review loop" }).closest("header")),
    );
    expect(header.getByText("Running")).toBeTruthy();
    expect(header.getByText("Full auto")).toBeTruthy();
    expect(timelineSeqs()).toEqual([1, 2]);
    expect(seen.composer?.members.map((item) => item.name)).toEqual(["human", "impl", "rev"]);
    expect(seen.composer?.disabled).toBe(false);
    expect(seen.members?.members.map((item) => item.name)).toEqual(["human", "impl", "rev"]);
    expect(seen.members?.providers.map((item) => item.id)).toEqual(["a", "b"]);
  });

  test("a new message from an event reaches the timeline", async () => {
    const core = await startApp();
    await showRoom(core);
    await settle(() => core.emit(appended(message(3))));
    expect(timelineSeqs()).toEqual([1, 2, 3]);
  });

  test("a failed read after a gap shows its error and Read again", async () => {
    const core = await startApp();
    await showRoom(core);
    await settle(() => core.emit(appended(message(9))));
    expect((await settledScreen()).getByText("Reading the missing messages…")).toBeTruthy();
    await waitForCall(core, "readMessages");
    await settle(() =>
      core.reject("readMessages", { kind: "unavailable", message: "the hub stopped" }),
    );
    const alert = (await settledScreen()).getByRole("alert");
    expect(alert.textContent).toContain("Some messages could not be read: the hub stopped");
    fireEvent.click(within(alert).getByRole("button", { name: "Read again" }));
    await waitForCall(core, "readMessages");
    await settle(() => core.resolve("readMessages", messages(3, 9)));
    await settled(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(timelineSeqs()).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9]);
  });
});

describe("with the Tauri IPC", () => {
  test("reads through the commands and shows the wizard", async () => {
    mockIPC(
      (cmd) => {
        switch (cmd) {
          case COMMANDS.appInfo:
            return INFO;
          case COMMANDS.listProviders:
            return [provider("a")];
          case COMMANDS.listRooms:
          case COMMANDS.listTemplates:
          case COMMANDS.listApprovals:
            return [];
          case COMMANDS.getAgentDefaults:
            return AGENT_DEFAULTS;
          default:
            return undefined;
        }
      },
      { shouldMockEvents: true },
    );
    render(<App />);
    await settled(() => expect(seen.wizard).not.toBeNull());
    expect(screen.getByText("Test App")).toBeTruthy();
  });

  test("an event that the core sends during list_rooms is not lost", async () => {
    mockIPC(
      (cmd) => {
        switch (cmd) {
          case COMMANDS.appInfo:
            return INFO;
          case COMMANDS.listProviders:
            return [];
          case COMMANDS.listRooms:
            // The listeners exist before the read, so this event reaches the
            // UI. The read result is older and has no room.
            void emit(EVENTS.roomChanged, summary());
            return [];
          case COMMANDS.getRoom:
            return snapshot();
          case COMMANDS.readMessages:
            return messages(1, 1);
          case COMMANDS.readRoomEvents:
          case COMMANDS.listTemplates:
          case COMMANDS.listApprovals:
            return [];
          case COMMANDS.getAgentDefaults:
            return AGENT_DEFAULTS;
          default:
            return undefined;
        }
      },
      { shouldMockEvents: true },
    );
    render(<App />);
    expect((await settledScreen()).getByRole("heading", { name: "Review loop" })).toBeTruthy();
    expect(timelineSeqs()).toEqual([1]);
  });

  test("the core://ready event shows the app also when app_info does not answer", async () => {
    mockIPC(
      (cmd) => {
        if (cmd === COMMANDS.appInfo) {
          void emit(EVENTS.coreReady, INFO);
          return new Promise<never>(() => undefined);
        }
        if (cmd === COMMANDS.getAgentDefaults) {
          return AGENT_DEFAULTS;
        }
        return cmd === COMMANDS.listRooms ||
          cmd === COMMANDS.listProviders ||
          cmd === COMMANDS.listTemplates ||
          cmd === COMMANDS.listApprovals
          ? []
          : undefined;
      },
      { shouldMockEvents: true },
    );
    render(<App />);
    expect((await settledScreen()).getByText("Test App")).toBeTruthy();
  });
});

describe("M3: the approvals tray and the settings page (docs/design-m3.md, 13.4)", () => {
  test("the header shows the open requests of list_approvals and approval://changed", async () => {
    const core = new FakeCore();
    core.manual("listApprovals");
    render(<App api={core.api} />);
    await settle(() => core.listen());
    await waitForCall(core, "listApprovals");
    await settle(() => {
      core.resolve("appInfo", INFO);
      core.resolve("listProviders", []);
      core.resolve("listRooms", [summary()]);
      core.resolve("listApprovals", [approval("a")]);
    });
    const button = (await settledScreen()).getByRole("button", { name: /^Approvals/ });
    expect(button.textContent).toBe("Approvals 1");
    await settle(() => core.emit(approvalChanged(approval("b", { createdAt: 101 }))));
    expect(button.textContent).toBe("Approvals 2");
    await settle(() => core.emit(approvalChanged(approval("a", { state: "closed" }))));
    expect(button.textContent).toBe("Approvals 1");
  });

  test("an answer in the tray goes to answer_approval", async () => {
    const core = await startApp();
    await showRoom(core);
    await settle(() => core.emit(approvalChanged(approval("a"))));
    fireEvent.click(screen.getByRole("button", { name: /^Approvals/ }));
    const tray = screen.getByRole("region", { name: "Approvals" });
    // The agent of the active room shows by its name.
    expect(tray.textContent).toContain("impl");
    await settle(() => fireEvent.click(within(tray).getByRole("button", { name: "Allow once" })));
    expect(core.calls("answerApproval")).toEqual([["a", { kind: "allow_once" }]]);
  });

  test("a failed read of the approvals shows its error, and Try again reads again", async () => {
    const core = new FakeCore();
    core.manual("listApprovals");
    render(<App api={core.api} />);
    await settle(() => core.listen());
    await waitForCall(core, "listApprovals");
    await settle(() => {
      core.resolve("appInfo", INFO);
      core.resolve("listProviders", []);
      core.resolve("listRooms", []);
      core.reject("listApprovals", { kind: "database", message: "locked" });
    });
    const alert = (await settledScreen()).getByRole("alert");
    expect(alert.textContent).toContain("The open approval requests could not be read: locked");
    fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    await waitForCall(core, "listApprovals");
  });

  test("Settings shows the settings page with the defaults, and Close shows the room", async () => {
    const core = await startApp();
    await showRoom(core);
    const settingsButton = screen.getByRole("button", { name: "Settings" });
    await settle(() => fireEvent.click(settingsButton));
    expect(settingsButton.getAttribute("aria-pressed")).toBe("true");
    expect(seen.settings?.defaults).toEqual(AGENT_DEFAULTS);
    expect(screen.queryByRole("heading", { name: "Review loop" })).toBeNull();
    const saved = { ...AGENT_DEFAULTS, compactThreshold: 60 };
    let save: Promise<void> | undefined;
    await settle(() => {
      save = seen.settings?.onSave(saved, AGENT_DEFAULTS.permissionPreset);
    });
    expect(core.calls("setAgentDefaults")).toEqual([[saved, AGENT_DEFAULTS.permissionPreset]]);
    await settle(() => core.resolve("setAgentDefaults", saved));
    await expect(save).resolves.toBeUndefined();
    expect(seen.settings?.defaults).toEqual(saved);
    await settle(() => seen.settings?.onClose());
    expect(screen.getByRole("heading", { name: "Review loop" })).toBeTruthy();
  });

  test("the wizard and the members panel get the defaults for new agents", async () => {
    const core = await startApp();
    await showRoom(core);
    expect(seen.members?.defaults).toEqual(AGENT_DEFAULTS);
    expect((seen.wizard as { defaults?: unknown } | null)?.defaults).toBeUndefined();
    fireEvent.click(screen.getByRole("button", { name: "New room" }));
    await settled(() => expect(seen.wizard).not.toBeNull());
    expect((seen.wizard as { defaults?: unknown } | null)?.defaults).toEqual(AGENT_DEFAULTS);
  });
});

test("the desktop never says a room in front (phone design 6.3: only the phone app does)", async () => {
  const tell = vi.fn<TellRoomInFront>();
  const core = await startApp(undefined, tell);
  await showRoom(core);
  expect(tell).not.toHaveBeenCalled();
});
