// Phone issue 1.3 (docs/design-phone.md, section 11): two screens that change
// the same thing. Each test runs two controllers (two stores) on one fake
// core. The fake core keeps the values of the core for the parts of the test,
// and sends the events that the real core sends after a write.

import { act, cleanup, fireEvent, render, within } from "@testing-library/react";
import { type JSX, useSyncExternalStore } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentDefaults } from "../bindings/AgentDefaults";
import type { ApprovalView } from "../bindings/ApprovalView";
import type { DataPart } from "../bindings/DataPart";
import type { NotificationSettings } from "../bindings/NotificationSettings";
import type { ProviderSettings } from "../bindings/ProviderSettings";
import type { RoomSettings } from "../bindings/RoomSettings";
import type { TemplateSummary } from "../bindings/TemplateSummary";
import { CoreError } from "../core/errors";
import { ApprovalsTray } from "../features/approvals/ApprovalsTray";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import { AgentDefaultsGroup } from "../features/settings/AgentDefaultsGroup";
import { CHANGED_ELSEWHERE } from "../features/settings/ChangedLine";
import { type CoreApi, type CoreController, createCoreController } from "./controller";
import { DATA_PARTS, dataRevision } from "./dataSignals";
import {
  AGENT_DEFAULTS,
  FakeCore,
  INFO,
  NOTIFICATION_SETTINGS,
  PROVIDER_SETTINGS,
} from "./fakeCore";
import {
  approval,
  approvalChanged,
  type Deferred,
  deferred,
  flushPromises,
  HUMAN,
  member,
  messages,
  provider,
  ROOM_ID,
  roomDeleted,
  snapshot,
  summary,
} from "./testing";
import { failOnConsoleErrors, settle } from "./testingDom";

failOnConsoleErrors();

const OTHER_ID = "room-2";
/** The text of the conflict (docs/design-phone.md, section 11.2). */
const CHANGED = "This changed in the meantime. Look at the new values and try again.";
/** The error of today for an answer to a request that another screen answered. */
const LATE = "this request ended before the answer";

let stops: (() => void)[] = [];

afterEach(() => {
  cleanup();
  for (const stop of stops) stop();
  stops = [];
  vi.useRealTimers();
  vi.restoreAllMocks();
});

/** One write of the fake core: the value of each part, as the core keeps it. */
type Data = {
  agentDefaults: AgentDefaults;
  roomDefaults: RoomSettings;
  notifications: NotificationSettings;
  providers: ProviderSettings;
  templates: TemplateSummary[];
  approvals: ApprovalView[];
  rooms: string[];
};

/**
 * The fake core of two screens: one `FakeCore` for the events and the
 * commands that the test does not name, and the values of the core for the
 * others. `apiFor` gives each screen its own api, so that a test can hold the
 * answer of one screen (`hold`).
 */
class SharedCore {
  readonly core = new FakeCore();
  readonly data: Data = {
    agentDefaults: AGENT_DEFAULTS,
    roomDefaults: DEFAULT_ROOM_SETTINGS,
    notifications: NOTIFICATION_SETTINGS,
    providers: PROVIDER_SETTINGS,
    templates: [],
    approvals: [],
    rooms: [ROOM_ID, OTHER_ID],
  };
  /** The count of the reads of each screen, by command. */
  readonly reads = new Map<string, number>();
  /** A held answer of a screen: the call waits until the test resolves it. */
  hold: { screen: string; gate: Deferred<void> } | null = null;

  /** Another screen (or the command of a screen) changed a part: the core sends `data://changed`. */
  changed(part: DataPart): void {
    this.core.emit({ name: "data://changed", payload: { part } });
  }

  private read<T>(screenName: string, command: string, value: () => T): Promise<T> {
    const key = `${screenName}:${command}`;
    this.reads.set(key, (this.reads.get(key) ?? 0) + 1);
    return Promise.resolve(value());
  }

  readsOf(screenName: string, command: string): number {
    return this.reads.get(`${screenName}:${command}`) ?? 0;
  }

  apiFor(name: string): CoreApi {
    const d = this.data;
    return {
      ...this.core.api,
      appInfo: () => Promise.resolve(INFO),
      listProviders: () => Promise.resolve([provider("a")]),
      listRooms: () =>
        Promise.resolve(
          d.rooms.map((id) =>
            summary(id === ROOM_ID ? { lastSeq: 2 } : { id, name: "Other room" }),
          ),
        ),
      getRoom: (roomId) =>
        Promise.resolve({
          ...snapshot([HUMAN, member("impl")]),
          room: summary(roomId === ROOM_ID ? { lastSeq: 2 } : { id: roomId, name: "Other room" }),
        }),
      readMessages: (roomId) => Promise.resolve(roomId === ROOM_ID ? messages(1, 2) : []),
      readRoomEvents: () => Promise.resolve([]),
      markRoomRead: () => Promise.resolve(),
      listApprovals: () => this.read(name, "listApprovals", () => d.approvals),
      answerApproval: async (approvalId, answer) => {
        const held = this.hold;
        if (held !== null && held.screen === name) await held.gate.promise;
        const open = d.approvals.find((item) => item.id === approvalId);
        if (open === undefined) {
          throw { kind: "invalid", message: LATE };
        }
        d.approvals = d.approvals.filter((item) => item.id !== approvalId);
        const state = answer.kind === "deny" ? "denied" : "allowed";
        this.core.emit(approvalChanged({ ...open, state }));
      },
      getAgentDefaults: () => this.read(name, "getAgentDefaults", () => d.agentDefaults),
      setAgentDefaults: async (defaults, expectedPreset) => {
        // The compare of the core (section 11.2): one step with the write.
        if (d.agentDefaults.permissionPreset !== expectedPreset) {
          throw { kind: "conflict", message: CHANGED };
        }
        d.agentDefaults = defaults;
        this.changed("agent_defaults");
        return defaults;
      },
      getRoomDefaults: () => this.read(name, "getRoomDefaults", () => d.roomDefaults),
      setRoomDefaults: async (settings) => {
        d.roomDefaults = settings;
        this.changed("room_defaults");
      },
      getNotificationSettings: () =>
        this.read(name, "getNotificationSettings", () => d.notifications),
      getProviderSettings: () => this.read(name, "getProviderSettings", () => d.providers),
      listTemplates: () => this.read(name, "listTemplates", () => d.templates),
      deleteRoom: async (roomId) => {
        d.rooms = d.rooms.filter((id) => id !== roomId);
        this.core.emit(roomDeleted(roomId));
      },
    };
  }
}

/** Starts the screens `a` and `b` on one shared core. Each shows the room `ROOM_ID`. */
async function twoScreens(shared = new SharedCore()) {
  const a = createCoreController(shared.apiFor("a"), { canSee: () => true });
  const b = createCoreController(shared.apiFor("b"), { canSee: () => true });
  stops.push(a.start(), b.start());
  shared.core.listen();
  for (let step = 0; step < 6; step += 1) await flushPromises();
  expect(a.getState().activeRoomId).toBe(ROOM_ID);
  expect(a.getState().room).not.toBeNull();
  expect(b.getState().activeRoomId).toBe(ROOM_ID);
  return { shared, a, b };
}

async function flush(): Promise<void> {
  for (let step = 0; step < 4; step += 1) await flushPromises();
}

describe("data://changed: each part of DataPart reaches the other screen", () => {
  test("agent_defaults: the other screen reads the defaults again", async () => {
    const { a, b } = await twoScreens();
    const next = { ...AGENT_DEFAULTS, compactThreshold: 60 };
    await a.saveAgentDefaults(next, AGENT_DEFAULTS.permissionPreset);
    await flush();
    expect(b.getState().agentDefaults).toEqual(next);
  });

  test("room_defaults: the other screen reads the room defaults again (the wizard uses them)", async () => {
    const { a, b } = await twoScreens();
    const next = { ...DEFAULT_ROOM_SETTINGS, depthCap: 3 };
    await a.saveRoomDefaults(next);
    await flush();
    expect(b.getState().roomDefaults).toEqual(next);
  });

  test("notifications and providers: only a screen that shows the settings page reads again", async () => {
    const { shared, a, b } = await twoScreens();
    shared.data.notifications = { ...NOTIFICATION_SETTINGS, quiet: true };
    shared.data.providers = { apiKeyFallback: { a: true } };
    shared.changed("notifications");
    shared.changed("providers");
    await flush();
    // No screen shows the settings page: no read.
    for (const screenName of ["a", "b"]) {
      expect(shared.readsOf(screenName, "getNotificationSettings")).toBe(0);
      expect(shared.readsOf(screenName, "getProviderSettings")).toBe(0);
    }
    b.openSettings();
    await flush();
    expect(b.getState().notificationSettings).toEqual(shared.data.notifications);
    const before = shared.readsOf("b", "getNotificationSettings");
    shared.data.notifications = { ...NOTIFICATION_SETTINGS, approval: false };
    shared.data.providers = { apiKeyFallback: {} };
    shared.changed("notifications");
    shared.changed("providers");
    await flush();
    expect(shared.readsOf("b", "getNotificationSettings")).toBe(before + 1);
    expect(b.getState().notificationSettings).toEqual(shared.data.notifications);
    expect(b.getState().providerSettings).toEqual(shared.data.providers);
    // The screen with no settings page still reads nothing.
    expect(shared.readsOf("a", "getNotificationSettings")).toBe(0);
    expect(a.getState().notificationSettings).toBeNull();
  });

  test("templates: the other screen reads the templates again", async () => {
    const { shared, b } = await twoScreens();
    shared.data.templates = [{ id: "t1", name: "Review", agentCount: 2, brief: "" }];
    shared.changed("templates");
    await flush();
    expect(b.getState().templates).toEqual(shared.data.templates);
  });

  test("repo_trust, approval_rules and worktrees: the signal of the part changes for the components that show it", async () => {
    const { shared } = await twoScreens();
    for (const part of ["repo_trust", "approval_rules", "worktrees"] as const) {
      const before = DATA_PARTS.map(dataRevision);
      shared.changed(part);
      const after = DATA_PARTS.map(dataRevision);
      DATA_PARTS.forEach((each, index) => {
        if (each === part) expect(after[index]).toBeGreaterThan(before[index] ?? 0);
        else expect(after[index]).toBe(before[index]);
      });
    }
  });

  test("core://resync gives the signal of each part and reads the templates and the defaults again", async () => {
    const { shared, b } = await twoScreens();
    const before = DATA_PARTS.map(dataRevision);
    const templates = shared.readsOf("b", "listTemplates");
    const defaults = shared.readsOf("b", "getAgentDefaults");
    shared.core.emit({ name: "core://resync", payload: { lost: 1 } });
    await flush();
    DATA_PARTS.forEach((_, index) => {
      expect(dataRevision(DATA_PARTS[index] ?? "templates")).toBeGreaterThan(before[index] ?? 0);
    });
    expect(shared.readsOf("b", "listTemplates")).toBe(templates + 1);
    expect(shared.readsOf("b", "getAgentDefaults")).toBe(defaults + 1);
    expect(b.getState().core.state).toBe("ready");
  });
});

describe("the compare of the preset (section 11.2)", () => {
  test("a stale save of the other screen gives conflict, writes nothing, and reads the new values", async () => {
    const { shared, a, b } = await twoScreens();
    const loaded = AGENT_DEFAULTS.permissionPreset;
    await a.saveAgentDefaults({ ...AGENT_DEFAULTS, permissionPreset: "full_auto" }, loaded);
    const written = shared.data.agentDefaults;
    await expect(
      b.saveAgentDefaults({ ...AGENT_DEFAULTS, compactThreshold: 90 }, loaded),
    ).rejects.toEqual(new CoreError("conflict", CHANGED));
    expect(shared.data.agentDefaults).toBe(written);
    await flush();
    expect(b.getState().agentDefaults).toEqual(written);
    // A save with the current preset works as before.
    await b.saveAgentDefaults({ ...written, compactThreshold: 90 }, written.permissionPreset);
    expect(shared.data.agentDefaults.compactThreshold).toBe(90);
  });
});

/** The state of a controller, for a component. */
function useControllerState(controller: CoreController) {
  return useSyncExternalStore(controller.subscribe, controller.getState);
}

/** The group "Defaults for new agents" of one screen. */
function DefaultsScreen(props: { controller: CoreController }): JSX.Element | null {
  const state = useControllerState(props.controller);
  if (state.agentDefaults === null) return null;
  return (
    <AgentDefaultsGroup
      defaults={state.agentDefaults}
      providers={state.providers}
      loadModels={() => new Promise(() => undefined)}
      onSave={props.controller.saveAgentDefaults}
    />
  );
}

/** The approvals tray of one screen. */
function TrayScreen(props: { controller: CoreController }): JSX.Element {
  const state = useControllerState(props.controller);
  return (
    <ApprovalsTray
      approvals={state.approvals}
      rooms={state.rooms}
      members={(id) => state.room?.members[id] ?? null}
      onAnswer={props.controller.answerApproval}
    />
  );
}

describe("a form with an edit, on two screens", () => {
  test("the form keeps its text, shows the line, and its save gives the conflict text", async () => {
    const { shared, a, b } = await twoScreens();
    const view = render(<DefaultsScreen controller={b} />);
    const form = within(view.container);
    fireEvent.change(form.getByLabelText("Threshold (percent)"), { target: { value: "90" } });
    // Screen A turns Full auto on.
    await settle(() =>
      a.saveAgentDefaults(
        { ...AGENT_DEFAULTS, permissionPreset: "full_auto" },
        AGENT_DEFAULTS.permissionPreset,
      ),
    );
    await settle(() => flush());
    expect((form.getByLabelText("Threshold (percent)") as HTMLInputElement).value).toBe("90");
    expect((form.getByLabelText("Permission preset") as HTMLSelectElement).value).toBe(
      AGENT_DEFAULTS.permissionPreset,
    );
    expect(form.getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    // The save of the stale form writes nothing: the preset of A stays.
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Save" })));
    await settle(() => flush());
    expect(form.getByRole("alert").textContent).toBe(`The defaults were not saved: ${CHANGED}`);
    expect(shared.data.agentDefaults.permissionPreset).toBe("full_auto");
    expect(shared.data.agentDefaults.compactThreshold).toBe(AGENT_DEFAULTS.compactThreshold);
    // Use the new values, then the save works.
    fireEvent.click(form.getByRole("button", { name: "Use the new values" }));
    fireEvent.change(form.getByLabelText("Threshold (percent)"), { target: { value: "90" } });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Save" })));
    await settle(() => flush());
    expect(shared.data.agentDefaults).toEqual({
      ...AGENT_DEFAULTS,
      permissionPreset: "full_auto",
      compactThreshold: 90,
    });
  });
});

describe("an approval on two screens", () => {
  test("an approval that the other screen answered goes away", async () => {
    const shared = new SharedCore();
    shared.data.approvals = [approval("a")];
    const { a, b } = await twoScreens(shared);
    const viewA = render(<TrayScreen controller={a} />);
    const viewB = render(<TrayScreen controller={b} />);
    fireEvent.click(within(viewA.container).getByRole("button", { name: /^Approvals/ }));
    fireEvent.click(within(viewB.container).getByRole("button", { name: /^Approvals/ }));
    expect(within(viewA.container).getAllByRole("article")).toHaveLength(1);
    await settle(() =>
      fireEvent.click(within(viewB.container).getByRole("button", { name: "Allow once" })),
    );
    await settle(() => flush());
    expect(a.getState().approvals).toEqual([]);
    expect(within(viewA.container).queryAllByRole("article")).toHaveLength(0);
  });

  test("the late answer shows the text of today", async () => {
    const shared = new SharedCore();
    shared.data.approvals = [approval("a")];
    const { a, b } = await twoScreens(shared);
    const viewA = render(<TrayScreen controller={a} />);
    fireEvent.click(within(viewA.container).getByRole("button", { name: /^Approvals/ }));
    // The answer of screen A waits; screen B answers first.
    shared.hold = { screen: "a", gate: deferred<void>() };
    const gate = shared.hold.gate;
    await settle(() =>
      fireEvent.click(within(viewA.container).getByRole("button", { name: "Allow once" })),
    );
    await settle(() => b.answerApproval("a", { kind: "allow_once" }));
    await settle(async () => {
      gate.resolve();
      await flush();
    });
    expect(within(viewA.container).queryAllByRole("article")).toHaveLength(0);
    // The note of today (ApprovalsTray): the request, then the error of the core.
    const note = within(viewA.container).getByRole("alert").textContent ?? "";
    expect(note).toMatch(/^The request of impl .* ended before the answer: /);
    expect(note).toContain(LATE);
  });
});

describe("a room that another screen deletes (section 11.2)", () => {
  test("the other screen shows the notice and goes to another room; the deleting screen shows none", async () => {
    const { a, b } = await twoScreens();
    await a.deleteRoom(ROOM_ID);
    await flush();
    expect(a.getState().roomDeleted).toBeNull();
    expect(b.getState().roomDeleted).toEqual({ roomId: ROOM_ID, name: summary().name });
    expect(b.getState().activeRoomId).toBe(OTHER_ID);
    expect(b.getState().rooms[ROOM_ID]).toBeUndefined();
    // A choice of the user removes the notice.
    b.selectRoom(OTHER_ID);
    expect(b.getState().roomDeleted).toBeNull();
  });

  test("dismissRoomDeleted removes the notice", async () => {
    const { a, b } = await twoScreens();
    await a.deleteRoom(ROOM_ID);
    await flush();
    act(() => b.dismissRoomDeleted());
    expect(b.getState().roomDeleted).toBeNull();
  });

  test("a delete that the core refuses leaves no mark: a later delete of another screen shows the notice", async () => {
    const shared = new SharedCore();
    const { a } = await twoScreens(shared);
    const refused = {
      ...shared.apiFor("a"),
      deleteRoom: () => Promise.reject({ kind: "invalid", message: "running" }),
    };
    const c = createCoreController(refused, { canSee: () => true });
    stops.push(c.start());
    shared.core.listen();
    await flush();
    await expect(c.deleteRoom(ROOM_ID)).rejects.toEqual(new CoreError("invalid", "running"));
    await a.deleteRoom(ROOM_ID);
    await flush();
    expect(c.getState().roomDeleted).toEqual({ roomId: ROOM_ID, name: summary().name });
  });
});

describe("mark_room_read only while a person can see the window (section 11.2)", () => {
  async function startDefault() {
    const shared = new SharedCore();
    const api = shared.apiFor("a");
    const marks: [string, number][] = [];
    const controller = createCoreController(
      {
        ...api,
        markRoomRead: (roomId, seq) => {
          marks.push([roomId, seq]);
          return Promise.resolve();
        },
      },
      { markReadIntervalMs: 0 },
    );
    stops.push(controller.start());
    shared.core.listen();
    await flush();
    return { controller, marks };
  }

  test("no input of the user: no mark; an input marks the shown room", async () => {
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const { marks } = await startDefault();
    expect(marks).toEqual([]);
    fireEvent.pointerDown(window);
    expect(marks).toEqual([[ROOM_ID, 2]]);
  });

  test("a window with no focus marks nothing, also after an input", async () => {
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    const { marks } = await startDefault();
    fireEvent.keyDown(window);
    expect(marks).toEqual([]);
  });

  test("a hidden window marks nothing, also with the focus and an input", async () => {
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    const { marks } = await startDefault();
    fireEvent.pointerDown(window);
    expect(marks).toEqual([]);
    // The same window, visible again: the next input marks.
    visibility.mockReturnValue("visible");
    fireEvent.pointerDown(window);
    expect(marks).toEqual([[ROOM_ID, 2]]);
  });

  test("the focus of the window counts as an input (a click into the window from another app)", async () => {
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const { marks } = await startDefault();
    expect(marks).toEqual([]);
    fireEvent.focus(window);
    expect(marks).toEqual([[ROOM_ID, 2]]);
  });

  test("an input more than 2 minutes ago marks nothing", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    const { controller, marks } = await startDefault();
    fireEvent.keyDown(window);
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    vi.setSystemTime(Date.now() + 2 * 60 * 1000 + 1);
    await controller.resync();
    await flush();
    expect(marks).toEqual([]);
  });
});
