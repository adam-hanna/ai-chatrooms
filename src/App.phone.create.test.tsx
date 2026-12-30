// The create of a room on the phone (review of PR #608, P1-A). The create
// has no time limit, and the user can leave the wizard after 30 s. A create
// that ends then does not take the page that shows: a notice of the shell
// names the room, with Open. While it waits, a new wizard says so, and its
// Start asks before it sends one more create (P2-D). A failure after the
// user left also goes to a notice. With no room before it, a late create
// never takes the view either (P2-C).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import { FakeAgentCore } from "./features/agentView/testing";
import { resetSeen } from "./features/room/testDoubles";
import { BackLayersContext } from "./features/roomSettings/Modal";
import { PAGE_WRITE_LIMIT_MS } from "./features/roomSettings/pageWrite";
import { CREATE_ANOTHER_QUESTION, CREATE_WAITING_TEXT } from "./features/wizard/Wizard";
import { doubleSpec, WIZARD_DOUBLE_REASON } from "./features/wizard/wizard.testing";
import { createBackStack } from "./phone/nav";
import { type CommandName, FakeCore, INFO } from "./state/fakeCore";
import { flushPromises, HUMAN, member, messages, provider, summary } from "./state/testing";
import { failOnConsoleErrors, settle } from "./state/testingDom";

vi.mock("./core/platform", async (original) => {
  const real = await original<typeof import("./core/platform")>();
  return { ...real, platform: { ...real.platform, form: "phone" } };
});
vi.mock("./features/timeline/Timeline", async () => ({
  Timeline: (await import("./features/room/testDoubles")).TimelineDouble,
}));
vi.mock("./features/settings/SettingsPage", async () => ({
  SettingsPage: (await import("./features/roomSettings/subPage.testing")).SettingsPageWithGroup,
}));
vi.mock("./features/wizard/Wizard", async (original) => ({
  ...(await original<typeof import("./features/wizard/Wizard")>()),
  Wizard: (await import("./features/wizard/wizard.testing")).WizardWithWrite,
}));

failOnConsoleErrors();

const SECOND = summary({ id: "room-2", name: "Second room" });
const MADE = summary({ id: "room-new", name: "New loop" });

beforeEach(() => resetSeen());
afterEach(async () => {
  cleanup();
  await flushPromises();
  vi.useRealTimers();
});

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

async function startApp(rooms = [summary(), SECOND]) {
  const core = new FakeCore();
  const agents = new FakeAgentCore();
  const stack = createBackStack(null);
  render(
    <BackLayersContext.Provider value={stack}>
      <App api={core.api} agentApi={agents.api} />
    </BackLayersContext.Provider>,
  );
  await settle(() => core.listen());
  fireEvent.pointerDown(window);
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", rooms);
  });
  if (rooms.length > 0) {
    await waitForCall(core, "getRoom");
    await settle(() => {
      core.resolve("getRoom", { room: rooms[0] ?? summary(), members: [HUMAN, member("impl")] });
      core.resolve("readMessages", messages(1, 2));
    });
  }
  return { core, stack };
}

function roomsList(): HTMLElement {
  return screen.getByRole("navigation", { name: "Rooms" });
}

async function openWizard(): Promise<void> {
  await settle(() =>
    fireEvent.click(within(roomsList()).getByRole("button", { name: "New room" })),
  );
  screen.getByRole("form", { name: "Wizard double" });
}

async function startCreate(name: string): Promise<void> {
  await settle(() =>
    fireEvent.change(screen.getByRole("textbox", { name: "Name" }), { target: { value: name } }),
  );
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
}

/** Start, then leave the wizard after the time limit. */
async function startAndLeave(core: FakeCore, stack: ReturnType<typeof createBackStack>) {
  await openWizard();
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  await startCreate("New loop");
  expect(core.calls("createRoom")).toEqual([[doubleSpec("New loop")]]);
  // Back waits for the create, at most 30 s.
  await settle(() => stack.back());
  expect(screen.getByText(WIZARD_DOUBLE_REASON)).toBeTruthy();
  await settle(() => vi.advanceTimersByTime(PAGE_WRITE_LIMIT_MS));
  await settle(() => stack.back());
  expect(stack.depth()).toBe(0);
  vi.useRealTimers();
}

function madeSnapshot() {
  return { room: MADE, members: [HUMAN, member("impl", { roomId: MADE.id })] };
}

describe("a create that ends after the user left the wizard", () => {
  test("does not close the room that the user opened: a notice names the room, with Open", async () => {
    const { core, stack } = await startApp();
    await startAndLeave(core, stack);
    // The user opens another room.
    await settle(() =>
      fireEvent.click(within(roomsList()).getByRole("button", { name: /^Second room/ })),
    );
    await waitForCall(core, "getRoom");
    await settle(() => {
      core.resolve("getRoom", { room: SECOND, members: [HUMAN, member("impl")] });
      core.resolve("readMessages", messages(1, 2));
    });
    screen.getByRole("heading", { name: "Second room", level: 1 });
    expect(stack.depth()).toBe(1);
    await settle(() => core.resolve("createRoom", madeSnapshot()));
    // The page of the second room stays.
    expect(stack.depth()).toBe(1);
    screen.getByRole("heading", { name: "Second room", level: 1 });
    const notice = screen.getByText("The room New loop was made.").closest(".notice");
    if (!(notice instanceof HTMLElement)) throw new Error("no notice");
    expect(notice.getAttribute("role")).toBe("status");
    // The room is in the list.
    expect(
      within(roomsList()).queryByRole("button", { name: /^New loop/, hidden: true }),
    ).not.toBeNull();
    // Open shows the new room, and the notice goes.
    await settle(() => fireEvent.click(within(notice).getByRole("button", { name: "Open" })));
    await waitForCall(core, "getRoom");
    await settle(() => {
      core.resolve("getRoom", madeSnapshot());
      core.resolve("readMessages", []);
    });
    screen.getByRole("heading", { name: "New loop", level: 1 });
    expect(screen.queryByText("The room New loop was made.")).toBeNull();
  });

  test("the notice of a made room goes when the room opens from the list", async () => {
    const { core, stack } = await startApp();
    await startAndLeave(core, stack);
    await settle(() => core.resolve("createRoom", madeSnapshot()));
    expect(screen.getByText("The room New loop was made.")).toBeTruthy();
    await settle(() =>
      fireEvent.click(within(roomsList()).getByRole("button", { name: /^New loop/ })),
    );
    expect(screen.queryByText("The room New loop was made.")).toBeNull();
  });

  test("does not replace a second wizard: its form stays, and it waits for the first create", async () => {
    const { core, stack } = await startApp();
    await startAndLeave(core, stack);
    await openWizard();
    await settle(() =>
      fireEvent.change(screen.getByRole("textbox", { name: "Name" }), {
        target: { value: "Other loop" },
      }),
    );
    // The second wizard says that a create waits, and its Start asks first.
    expect(screen.getByText(CREATE_WAITING_TEXT)).toBeTruthy();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    expect(screen.getByText(CREATE_ANOTHER_QUESTION)).toBeTruthy();
    expect(core.calls("createRoom")).toHaveLength(1);
    await settle(() => core.resolve("createRoom", madeSnapshot()));
    // The second wizard stays, with its text.
    expect(stack.depth()).toBe(1);
    expect((screen.getByRole("textbox", { name: "Name" }) as HTMLInputElement).value).toBe(
      "Other loop",
    );
    expect(screen.getByText("The room New loop was made.")).toBeTruthy();
    expect(screen.queryByText(CREATE_WAITING_TEXT)).toBeNull();
  });

  test("after yes, a second wizard sends its create while the first one waits", async () => {
    const { core, stack } = await startApp();
    await startAndLeave(core, stack);
    await openWizard();
    await startCreate("Other loop");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start another room" })));
    expect(core.calls("createRoom")).toEqual([
      [doubleSpec("New loop")],
      [doubleSpec("Other loop")],
    ]);
    // The second create ends first: it shows its room, in its own wizard page.
    const other = summary({ id: "room-other", name: "Other loop" });
    await settle(() =>
      core.resolveAt("createRoom", 1, {
        room: other,
        members: [HUMAN, member("impl", { roomId: other.id })],
      }),
    );
    screen.getByRole("heading", { name: "Other loop", level: 1 });
    // The first create ends later: a notice, and the room of the second stays.
    await settle(() => core.resolve("createRoom", madeSnapshot()));
    screen.getByRole("heading", { name: "Other loop", level: 1 });
    expect(screen.getByText("The room New loop was made.")).toBeTruthy();
  });

  test("with no room before it, does not replace a second wizard either", async () => {
    const { core, stack } = await startApp([]);
    await startAndLeave(core, stack);
    await openWizard();
    await settle(() =>
      fireEvent.change(screen.getByRole("textbox", { name: "Name" }), {
        target: { value: "Other loop" },
      }),
    );
    await settle(() => core.resolve("createRoom", madeSnapshot()));
    // The `room://changed` of the room comes after the answer.
    await settle(() => core.emit({ name: "room://changed", payload: MADE }));
    expect(stack.depth()).toBe(1);
    expect((screen.getByRole("textbox", { name: "Name" }) as HTMLInputElement).value).toBe(
      "Other loop",
    );
    expect(screen.getByText("The room New loop was made.")).toBeTruthy();
  });

  test("with no room before it, does not replace the Settings page (P2-C)", async () => {
    const { core, stack } = await startApp([]);
    await startAndLeave(core, stack);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
    screen.getByRole("heading", { name: "Settings", level: 1 });
    await settle(() => core.resolve("createRoom", madeSnapshot()));
    await settle(() => core.emit({ name: "room://changed", payload: MADE }));
    expect(stack.depth()).toBe(1);
    screen.getByRole("heading", { name: "Settings", level: 1 });
    expect(screen.queryByRole("heading", { name: "New loop", level: 1 })).toBeNull();
    expect(screen.getByText("The room New loop was made.")).toBeTruthy();
    expect(
      within(roomsList()).queryByRole("button", { name: /^New loop/, hidden: true }),
    ).not.toBeNull();
  });

  test("with no room before it, does not replace a settings group with a draft (P2-C)", async () => {
    const { core, stack } = await startApp([]);
    await startAndLeave(core, stack);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open Double group" })));
    screen.getByRole("heading", { name: "Double group", level: 1 });
    await settle(() =>
      fireEvent.change(screen.getByRole("textbox", { name: "Note" }), {
        target: { value: "my draft" },
      }),
    );
    await settle(() => core.resolve("createRoom", madeSnapshot()));
    await settle(() => core.emit({ name: "room://changed", payload: MADE }));
    expect(stack.depth()).toBe(2);
    screen.getByRole("heading", { name: "Double group", level: 1 });
    expect((screen.getByRole("textbox", { name: "Note" }) as HTMLInputElement).value).toBe(
      "my draft",
    );
    // Back shows Settings, not the new room.
    await settle(() => stack.back());
    screen.getByRole("heading", { name: "Settings", level: 1 });
  });

  test("a failure after the user left goes to a notice that names the room", async () => {
    const { core, stack } = await startApp();
    await startAndLeave(core, stack);
    await settle(() => core.reject("createRoom", { kind: "io", message: "the disk is full" }));
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("The room New loop was not made: ");
    expect(alert.textContent).toContain("the disk is full");
    await settle(() => fireEvent.click(within(alert).getByRole("button", { name: "OK" })));
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("a create that ends while its wizard is open", () => {
  test("shows the new room in the page of the wizard, with no notice", async () => {
    const { core, stack } = await startApp();
    await openWizard();
    await startCreate("New loop");
    await settle(() => core.resolve("createRoom", madeSnapshot()));
    expect(stack.depth()).toBe(1);
    screen.getByRole("heading", { name: "New loop", level: 1 });
    expect(screen.queryByText("The room New loop was made.")).toBeNull();
  });

  test("a failure shows in the wizard, not in a notice", async () => {
    const { core } = await startApp();
    await openWizard();
    await startCreate("New loop");
    await settle(() => core.reject("createRoom", { kind: "io", message: "the disk is full" }));
    const form = screen.getByRole("form", { name: "Wizard double" });
    expect(within(form).getByRole("alert").textContent).toContain("the disk is full");
    expect(screen.getAllByRole("alert")).toHaveLength(1);
  });
});
