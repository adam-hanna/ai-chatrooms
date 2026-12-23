// The gate in the room view (docs/design-m5.md, sections 15.3, 15.5 and
// 15.7): the banner of a room with no moderator and its "Add moderator",
// which opens the dialog of the real members panel; the banner of a
// moderator that cannot run, with Retry; the cost line; and the count in
// place of the mark "Quiet". The real controller runs on the fake core.

import { cleanup, fireEvent, render, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import { App } from "../../App";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { CoreError } from "../../core/errors";
import { AGENT_DEFAULTS, type CommandName, FakeCore, INFO } from "../../state/fakeCore";
import {
  flushPromises,
  HUMAN,
  member,
  memberChanged,
  message,
  provider,
  ROOM_ID,
  roomChanged,
  snapshot,
  summary,
} from "../../state/testing";
import { failOnConsoleErrors, settle, settledScreen } from "../../state/testingDom";
import { MODERATOR_ABOUT, MODERATOR_PROMPT } from "../agentForm/rolePresets";
import { MODERATOR_CANNOT_RUN, NO_MODERATOR_BANNER } from "./GateBanners";
import { moderatorTurnsTitle } from "./RoomView";

// The pages that this file does not check are doubles.
vi.mock("../wizard/Wizard", async () => ({
  Wizard: (await import("./testDoubles")).WizardDouble,
}));
vi.mock("../settings/SettingsPage", async () => ({
  SettingsPage: (await import("./testDoubles")).SettingsPageDouble,
}));

failOnConsoleErrors();

afterEach(async () => {
  cleanup();
  await flushPromises();
});

const MOD = member("mod", { name: "moderator", role: "moderator", isModerator: true });
const IMPL = member("impl");
const REV = member("rev", { name: "reviewer" });

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

/** Starts the app on a fake core, and shows the room `ROOM_ID`. */
async function startRoom(room: RoomSummary, members: MemberView[]) {
  const core = new FakeCore();
  render(<App api={core.api} />);
  await settle(() => core.listen());
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", [room]);
  });
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", { ...snapshot(members), room });
    core.resolve("readMessages", [
      message(1, { from: IMPL.id, to: [REV.id], routingState: "needs_human" }),
    ]);
  });
  const screen = await settledScreen();
  return { core, screen };
}

function bannerOf(screen: Awaited<ReturnType<typeof settledScreen>>, name: string) {
  return screen.queryByRole("region", { name });
}

describe("the banner of a room with no moderator (design-m5 15.3)", () => {
  test("shows its text; Add moderator opens the dialog of the members panel and sends set_moderator", async () => {
    const room = summary({ hasModerator: false, needsRouting: 1 });
    const { core, screen } = await startRoom(room, [HUMAN, IMPL, REV]);
    const banner = bannerOf(screen, "No moderator");
    expect(banner?.querySelector("p")?.textContent).toBe(NO_MODERATOR_BANNER);
    expect(NO_MODERATOR_BANNER).toBe(
      "This room has no moderator. Messages between agents wait until you add one. You can deliver a waiting message yourself.",
    );
    const button = within(banner as HTMLElement).getByRole("button", { name: "Add moderator" });
    // WebKit does not focus a button at a click: the test does not focus it either.
    await settle(() => fireEvent.click(button));
    const dialog = screen.getByRole("dialog", { name: "Add moderator" });
    await settle(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: "Add moderator" })),
    );
    expect(core.calls("setModerator")).toEqual([
      [
        ROOM_ID,
        {
          name: "moderator",
          settings: {
            provider: "a",
            model: null,
            effort: null,
            // Issue #428: the default description of the moderator.
            about: MODERATOR_ABOUT,
            prompt: MODERATOR_PROMPT,
            // The defaults for new agents, sent explicitly (review of PR #418).
            contextPolicy: AGENT_DEFAULTS.moderatorPolicy,
            compactThreshold: AGENT_DEFAULTS.compactThreshold,
          },
        },
      ],
    ]);
    await settle(() => core.resolve("setModerator", MOD));
    expect(screen.queryByRole("dialog")).toBeNull();
    // The banner is still there until the core says the room has a moderator.
    expect(document.activeElement).toBe(button);
    await settle(() => {
      core.emit(memberChanged(MOD));
      core.emit(roomChanged({ ...room, hasModerator: true }));
    });
    expect(bannerOf(screen, "No moderator")).toBeNull();
    // The banner button went away with the focus: the focus goes to a target that exists.
    expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1 }));
  });

  test("Cancel closes the dialog, and the focus goes back to the banner button", async () => {
    const { core, screen } = await startRoom(summary(), [HUMAN, IMPL, REV]);
    const button = within(bannerOf(screen, "No moderator") as HTMLElement).getByRole("button", {
      name: "Add moderator",
    });
    await settle(() => fireEvent.click(button));
    const dialog = screen.getByRole("dialog", { name: "Add moderator" });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(button);
    // The banner opens the dialog again.
    await settle(() => fireEvent.click(button));
    expect(screen.getByRole("dialog", { name: "Add moderator" })).toBeTruthy();
    expect(core.calls("setModerator")).toEqual([]);
  });

  test("an error of the core shows in the dialog, and the dialog stays open", async () => {
    const { core, screen } = await startRoom(summary(), [HUMAN, IMPL, REV]);
    await settle(() =>
      fireEvent.click(
        within(bannerOf(screen, "No moderator") as HTMLElement).getByRole("button", {
          name: "Add moderator",
        }),
      ),
    );
    const dialog = screen.getByRole("dialog", { name: "Add moderator" });
    await settle(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: "Add moderator" })),
    );
    await settle(() => core.reject("setModerator", new CoreError("invalid", "not yet")));
    expect(screen.getByRole("dialog", { name: "Add moderator" })).toBeTruthy();
    expect(within(dialog).getByText(/not yet/)).toBeTruthy();
  });

  test("a running room of an earlier version: a message with an @name sends (owner session, #439)", async () => {
    // The agents of an earlier version: no model, Full auto, no moderator.
    const old = [
      HUMAN,
      member("impl", { model: null, permissionPreset: "full_auto" }),
      member("rev", { name: "reviewer", model: null, permissionPreset: "full_auto" }),
    ];
    const { core, screen } = await startRoom(
      summary({ hasModerator: false, state: "running" }),
      old,
    );
    expect(bannerOf(screen, "No moderator")).not.toBeNull();
    const box = screen.getByLabelText("Message");
    const send = () => screen.getByRole("button", { name: "Send" }) as HTMLButtonElement;
    // With no name, Send waits by design: the hub has no moderator to ask.
    await settle(() => fireEvent.change(box, { target: { value: "who takes this?" } }));
    expect(screen.getByText(/^To: nobody/)).toBeTruthy();
    expect(send().disabled).toBe(true);
    await settle(() => fireEvent.change(box, { target: { value: "@impl fix the parser" } }));
    expect(screen.getByText("To: impl.")).toBeTruthy();
    expect(send().disabled).toBe(false);
    await settle(() => fireEvent.click(send()));
    expect(core.calls("postMessage")).toEqual([
      [
        ROOM_ID,
        {
          to: ["impl"],
          body: "@impl fix the parser",
          kind: "message",
          replyTo: null,
          urgent: false,
        },
      ],
    ]);
  });

  test("a closed room shows no banner", async () => {
    const { screen } = await startRoom(summary({ state: "closed" }), [HUMAN, IMPL, REV]);
    expect(bannerOf(screen, "No moderator")).toBeNull();
    expect(screen.queryByRole("button", { name: "Add moderator" })).toBeNull();
  });

  test("a room with a moderator shows no banner", async () => {
    const { screen } = await startRoom(summary({ hasModerator: true }), [HUMAN, MOD, IMPL, REV]);
    expect(bannerOf(screen, "No moderator")).toBeNull();
    expect(bannerOf(screen, "The moderator cannot run")).toBeNull();
  });
});

describe("the banner of a moderator that cannot run (design-m5 15.3, 17)", () => {
  const room = summary({ hasModerator: true, waiting: 2 });

  test.each<[string, Partial<MemberView>, string]>([
    ["error", { state: "error" }, "Error"],
    ["stopped", { state: "stopped" }, "Stopped"],
    ["held", { state: "held", hold: { reason: "room_paused", until: null } }, "Held: room paused"],
  ])("%s: the text, the count and the state text of its card", async (_name, change, state) => {
    const { screen } = await startRoom(room, [HUMAN, { ...MOD, ...change }, IMPL, REV]);
    const banner = bannerOf(screen, "The moderator cannot run") as HTMLElement;
    expect(banner.querySelector("p")?.textContent).toBe(
      `${MODERATOR_CANNOT_RUN} 2 messages between agents wait. State: ${state}`,
    );
    expect(MODERATOR_CANNOT_RUN).toBe("The moderator cannot run now.");
    const retry = within(banner).queryByRole("button", { name: "Retry" });
    expect(retry === null).toBe(change.state !== "error");
  });

  test("a held moderator names the limit of the moderator", async () => {
    const until = Date.now() + 60_000;
    const { screen } = await startRoom(
      summary({
        hasModerator: true,
        waiting: 1,
        settings: { ...room.settings, moderatorTurnsPerHour: 90 },
      }),
      [HUMAN, { ...MOD, state: "held", hold: { reason: "turn_limit", until } }, IMPL],
    );
    const text = bannerOf(screen, "The moderator cannot run")?.querySelector("p")?.textContent;
    expect(text).toMatch(/^The moderator cannot run now\. 1 message between agents waits\. /);
    expect(text).toMatch(/: 90 turns in an hour$/);
  });

  test("Retry is the Retry of the card: it sends retry_member, one command for two clicks", async () => {
    const { core, screen } = await startRoom(room, [
      HUMAN,
      { ...MOD, state: "error", error: { kind: "process_exited", message: "exit 1" } },
      IMPL,
    ]);
    const banner = bannerOf(screen, "The moderator cannot run") as HTMLElement;
    const retry = within(banner).getByRole("button", { name: "Retry" });
    fireEvent.click(retry);
    fireEvent.click(retry);
    await settle();
    expect(core.calls("retryMember")).toEqual([[MOD.id]]);
    expect(within(banner).getByRole("button", { name: "Retrying…" })).toHaveProperty(
      "disabled",
      true,
    );
    await settle(() => core.reject("retryMember", new CoreError("unavailable", "no login")));
    expect(within(banner).getByRole("alert").textContent).toBe("Retry failed: no login");
  });

  test("a Retry that works: the banner goes away, and the focus goes to the room heading", async () => {
    const failed: MemberView = {
      ...MOD,
      state: "error",
      error: { kind: "process_exited", message: "exit 1" },
    };
    const { core, screen } = await startRoom(room, [HUMAN, failed, IMPL]);
    const retry = within(bannerOf(screen, "The moderator cannot run") as HTMLElement).getByRole(
      "button",
      { name: "Retry" },
    );
    retry.focus();
    await settle(() => fireEvent.click(retry));
    await settle(() => core.resolve("retryMember", undefined));
    await settle(() => core.emit(memberChanged({ ...MOD, state: "starting" })));
    expect(bannerOf(screen, "The moderator cannot run")).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1 }));
  });

  test("no banner when the only cause is a pause of the room by the user", async () => {
    const held: MemberView = {
      ...MOD,
      state: "held",
      hold: { reason: "room_paused", until: null },
    };
    const { screen } = await startRoom({ ...room, state: "paused", pauseReason: "human" }, [
      HUMAN,
      held,
      IMPL,
    ]);
    expect(bannerOf(screen, "The moderator cannot run")).toBeNull();
  });

  test("a pause of the turn budget still shows the banner", async () => {
    const held: MemberView = {
      ...MOD,
      state: "held",
      hold: { reason: "room_paused", until: null },
    };
    const { screen } = await startRoom({ ...room, state: "paused", pauseReason: "turn_budget" }, [
      HUMAN,
      held,
      IMPL,
    ]);
    expect(bannerOf(screen, "The moderator cannot run")).toBeTruthy();
  });

  test.each<[string, Partial<RoomSummary>, Partial<MemberView>]>([
    ["no message waits for it", { waiting: 0 }, { state: "error" }],
    ["it runs", {}, { state: "running" }],
    ["it starts", {}, { state: "starting" }],
    ["the room is closed", { state: "closed" }, { state: "stopped" }],
  ])("no banner when %s", async (_name, change, moderator) => {
    const { screen } = await startRoom({ ...room, ...change }, [
      HUMAN,
      { ...MOD, ...moderator },
      IMPL,
    ]);
    expect(bannerOf(screen, "The moderator cannot run")).toBeNull();
  });
});

describe("the head of the room (design-m5 15.3, 15.5)", () => {
  test("the cost line has the count and its title", async () => {
    await startRoom(summary({ hasModerator: true, moderatorTurns: 7, turnsUsed: 40 }), [
      HUMAN,
      MOD,
      IMPL,
    ]);
    const cost = document.querySelector(".room-cost") as HTMLElement;
    // The visible part has the title; a screen reader reads the hidden text once.
    const visible = cost.querySelector("[aria-hidden='true']");
    expect(visible?.textContent).toBe("Moderator turns: 7");
    expect(visible?.getAttribute("title")).toBe(
      "Of 40 turns in this room. The count of moderator turns starts with moderated rooms.",
    );
    expect(moderatorTurnsTitle(40)).toBe(visible?.getAttribute("title"));
    expect(cost.querySelector(".room-sr-only")?.textContent).toBe(
      "Moderator turns: 7. Of 40 turns in this room. The count of moderator turns starts with moderated rooms.",
    );
  });

  test("a quiet room with a waiting message shows the count and no Quiet mark", async () => {
    const room = summary({ quiet: true, needsRouting: 1 });
    const { core, screen } = await startRoom(room, [HUMAN, IMPL, REV]);
    const header = document.querySelector(".room-header") as HTMLElement;
    expect(header.querySelector(".room-state")?.textContent).toBe("Running");
    expect(screen.getByRole("button", { name: "1 message waits for a decision" })).toBeTruthy();
    const sidebar = screen.getByRole("navigation", { name: "Rooms" });
    expect(within(sidebar).queryByText("Quiet")).toBeNull();
    // The message is decided: the room is quiet again.
    await settle(() => core.emit(roomChanged({ ...room, needsRouting: 0 })));
    expect(header.querySelector(".room-state")?.textContent).toBe("Quiet");
    expect(within(sidebar).getByText("Quiet")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /wait.? for a decision$/ })).toBeNull();
  });
});
