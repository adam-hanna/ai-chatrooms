import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import { COMMANDS } from "./core/commands";
import { EVENTS } from "./core/events";
import { resetSeen, seen, timelineSeqs } from "./features/room/testDoubles";
import { type CommandName, FakeCore, INFO } from "./state/fakeCore";
import {
  appended,
  HUMAN,
  member,
  message,
  messages,
  provider,
  snapshot,
  summary,
} from "./state/testing";

// The shell tests check the props that the parts get, not their output. Issues
// #70 and #71 replace the parts with no change to this file (design 8.4).
vi.mock("./features/timeline/Timeline", async () => ({
  Timeline: (await import("./features/room/testDoubles")).TimelineDouble,
}));
vi.mock("./features/composer/Composer", async () => ({
  Composer: (await import("./features/room/testDoubles")).ComposerDouble,
}));
vi.mock("./features/members/MembersPanel", async () => ({
  MembersPanel: (await import("./features/room/testDoubles")).MembersPanelDouble,
}));

beforeEach(() => {
  resetSeen();
});

afterEach(async () => {
  cleanup();
  // The hook stops its listeners in a promise callback after the unmount. Let
  // it run before the mocks go away.
  await new Promise((resolve) => setTimeout(resolve, 0));
  clearMocks();
});

function element(value: HTMLElement | null | undefined): HTMLElement {
  if (value === null || value === undefined) {
    throw new Error("the element does not exist");
  }
  return value;
}

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await waitFor(() => expect(core.calls(name).length).toBeGreaterThan(0));
}

/** Starts the app on a fake core that is ready and has the given rooms. */
async function startApp(rooms = [summary()]) {
  const core = new FakeCore();
  render(<App api={core.api} />);
  act(() => core.listen());
  await waitForCall(core, "listRooms");
  act(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a"), provider("b")]);
    core.resolve("listRooms", rooms);
  });
  return core;
}

async function showRoom(core: FakeCore, list = messages(1, 2)): Promise<void> {
  await waitForCall(core, "getRoom");
  act(() => {
    core.resolve("getRoom", snapshot([HUMAN, member("impl"), member("rev")]));
    core.resolve("readMessages", list);
  });
  await screen.findByRole("heading", { name: "Review loop" });
}

describe("the shell", () => {
  test("shows the startup, then the product name from app_info", async () => {
    const core = new FakeCore();
    render(<App api={core.api} />);
    expect(screen.getByRole("status").textContent).toBe("Starting the core…");
    act(() => core.listen());
    await waitForCall(core, "appInfo");
    act(() => core.resolve("appInfo", INFO));
    expect(await screen.findByText("Test App")).toBeTruthy();
    expect(screen.getByRole("status").textContent).toBe("Reading the rooms…");
  });

  test("shows the error when the core did not start", async () => {
    const core = new FakeCore();
    render(<App api={core.api} />);
    act(() => core.listen());
    await waitForCall(core, "appInfo");
    act(() => core.reject("appInfo", { kind: "startup", message: "disk full" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("The core did not start");
    expect(alert.textContent).toContain("disk full");
  });

  test("a failed read of the rooms shows its error and Try again reads again", async () => {
    const core = new FakeCore();
    render(<App api={core.api} />);
    act(() => core.listen());
    await waitForCall(core, "listRooms");
    act(() => {
      core.resolve("appInfo", INFO);
      core.reject("listRooms", { kind: "database", message: "locked" });
    });
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("The rooms could not be read.");
    expect(alert.textContent).toContain("locked");
    fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    await waitForCall(core, "listRooms");
    expect(screen.getByRole("status").textContent).toBe("Reading the rooms…");
  });

  test("a failed read of the room shows its error", async () => {
    const core = await startApp();
    await waitForCall(core, "getRoom");
    act(() => {
      core.reject("getRoom", { kind: "not_found", message: "no such room" });
      core.resolve("readMessages", []);
    });
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("The room could not be read.");
    expect(within(alert).getByRole("button", { name: "Try again" })).toBeTruthy();
  });
});

describe("no room", () => {
  test("shows the setup form", async () => {
    await startApp([]);
    expect(await screen.findByRole("heading", { name: "New room" })).toBeTruthy();
    expect(screen.getByText("Each agent runs on Full auto in this version.")).toBeTruthy();
  });

  test("the form creates the room, and the app then shows it", async () => {
    const core = await startApp([]);
    await screen.findByRole("heading", { name: "New room" });
    fireEvent.change(screen.getByLabelText("Room name"), { target: { value: "Review loop" } });
    fireEvent.change(screen.getByLabelText("Repository path"), {
      target: { value: "/work/repo" },
    });
    const names = screen.getAllByLabelText("Name");
    fireEvent.change(element(names[0]), { target: { value: "impl" } });
    fireEvent.change(element(names[1]), { target: { value: "rev" } });
    fireEvent.click(screen.getByRole("button", { name: "Create room" }));

    await waitForCall(core, "createRoom");
    expect(core.calls("createRoom")[0]?.[0].agents.map((agent) => agent.provider)).toEqual([
      "a",
      "b",
    ]);
    act(() => core.resolve("createRoom", snapshot([HUMAN, member("impl"), member("rev")])));
    const heading = await screen.findByRole("heading", { name: "Review loop" });
    expect(document.activeElement).toBe(heading);
    expect(core.log).not.toContain("getRoom");
  });

  test("a refused room shows the message of the core at the form", async () => {
    const core = await startApp([]);
    await screen.findByRole("heading", { name: "New room" });
    fireEvent.change(screen.getByLabelText("Room name"), { target: { value: "Room" } });
    fireEvent.change(screen.getByLabelText("Repository path"), {
      target: { value: "/missing" },
    });
    const names = screen.getAllByLabelText("Name");
    fireEvent.change(element(names[0]), { target: { value: "impl" } });
    fireEvent.change(element(names[1]), { target: { value: "rev" } });
    fireEvent.click(screen.getByRole("button", { name: "Create room" }));
    await waitForCall(core, "createRoom");
    act(() => core.reject("createRoom", { kind: "invalid", message: "/missing does not exist" }));
    expect(
      await screen.findByText(/The core refused the room: \/missing does not exist/),
    ).toBeTruthy();
  });
});

describe("a room", () => {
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
    act(() => core.emit(appended(message(3))));
    expect(timelineSeqs()).toEqual([1, 2, 3]);
  });

  test("a failed read after a gap shows its error and Read again", async () => {
    const core = await startApp();
    await showRoom(core);
    act(() => core.emit(appended(message(9))));
    expect(await screen.findByText("Reading the missing messages…")).toBeTruthy();
    await waitForCall(core, "readMessages");
    act(() => core.reject("readMessages", { kind: "unavailable", message: "the hub stopped" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("Some messages could not be read: the hub stopped");
    fireEvent.click(within(alert).getByRole("button", { name: "Read again" }));
    await waitForCall(core, "readMessages");
    act(() => core.resolve("readMessages", messages(3, 9)));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(timelineSeqs()).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9]);
  });
});

describe("with the Tauri IPC", () => {
  test("reads through the commands and shows the setup form", async () => {
    mockIPC(
      (cmd) => {
        switch (cmd) {
          case COMMANDS.appInfo:
            return INFO;
          case COMMANDS.listProviders:
            return [provider("a")];
          case COMMANDS.listRooms:
            return [];
          default:
            return undefined;
        }
      },
      { shouldMockEvents: true },
    );
    render(<App />);
    expect(await screen.findByRole("heading", { name: "New room" })).toBeTruthy();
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
          default:
            return undefined;
        }
      },
      { shouldMockEvents: true },
    );
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Review loop" })).toBeTruthy();
    expect(timelineSeqs()).toEqual([1]);
  });

  test("the core://ready event shows the app also when app_info does not answer", async () => {
    mockIPC(
      (cmd) => {
        if (cmd === COMMANDS.appInfo) {
          void emit(EVENTS.coreReady, INFO);
          return new Promise<never>(() => undefined);
        }
        return cmd === COMMANDS.listRooms || cmd === COMMANDS.listProviders ? [] : undefined;
      },
      { shouldMockEvents: true },
    );
    render(<App />);
    expect(await screen.findByText("Test App")).toBeTruthy();
  });
});
