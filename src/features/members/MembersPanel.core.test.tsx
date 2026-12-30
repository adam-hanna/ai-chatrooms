// The agent dialog with the real controller and the fake core
// (docs/design-m5.md, sections 13.4, 13.7 and 15.2): Add agent, Edit and
// Replace send the commands of today and `set_moderator`, and an answer of
// the core shows in the dialog. Until issue 3.1 the core answers
// `NotImplemented` to `set_moderator`.

import { cleanup, fireEvent, render, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import { App } from "../../App";
import { CoreError } from "../../core/errors";
import { type CommandName, FakeCore, INFO } from "../../state/fakeCore";
import {
  flushPromises,
  HUMAN,
  member,
  messages,
  provider,
  ROOM_ID,
  snapshot,
  summary,
} from "../../state/testing";
import { failOnConsoleErrors, settle, settledScreen } from "../../state/testingDom";
import { MODERATOR_PROMPT } from "../agentForm/rolePresets";

// The other parts of the room view are doubles: this file checks the panel.
vi.mock("../timeline/Timeline", async () => ({
  Timeline: (await import("../room/testDoubles")).TimelineDouble,
}));
vi.mock("../composer/Composer", async () => ({
  Composer: (await import("../room/testDoubles")).ComposerDouble,
}));
vi.mock("../roomSettings/RoomSettings", async () => ({
  RoomSettings: (await import("../room/testDoubles")).RoomSettingsDouble,
}));
vi.mock("../roomSettings/RoomActions", async () => ({
  RoomActions: (await import("../room/testDoubles")).RoomActionsDouble,
}));
vi.mock("../wizard/Wizard", async () => ({
  Wizard: (await import("../room/testDoubles")).WizardDouble,
}));
vi.mock("../settings/SettingsPage", async () => ({
  SettingsPage: (await import("../room/testDoubles")).SettingsPageDouble,
}));

failOnConsoleErrors();

afterEach(async () => {
  cleanup();
  await flushPromises();
});

const MODERATOR = member("mod", {
  name: "moderator",
  role: "moderator",
  isModerator: true,
  permissionPreset: "ask",
  contextPolicy: "restart",
});

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

/** Starts the app on a fake core, and shows the room `ROOM_ID` with a moderator. */
async function startRoom() {
  const core = new FakeCore();
  render(<App api={core.api} />);
  await settle(() => core.listen());
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a"), provider("b")]);
    core.resolve("listRooms", [summary({ hasModerator: true })]);
  });
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", {
      ...snapshot([HUMAN, member("impl"), MODERATOR]),
      room: summary({ hasModerator: true }),
    });
    core.resolve("readMessages", messages(1, 2));
  });
  const screen = await settledScreen();
  return { core, screen };
}

describe("the agent dialog with the real controller", () => {
  test("Replace sends set_moderator; the NotImplemented answer shows in the dialog", async () => {
    const { core, screen } = await startRoom();
    const card = screen.getByRole("article", { name: "moderator" });
    await settle(() =>
      fireEvent.click(within(card).getByRole("button", { name: "Replace moderator" })),
    );
    expect(core.calls("getMemberSettings")).toEqual([["mod"]]);
    await settle(() =>
      core.resolve("getMemberSettings", {
        role: "moderator",
        about: "",
        prompt: MODERATOR_PROMPT,
        model: null,
        effort: null,
        permissionPreset: "ask",
        contextPolicy: "restart",
        compactThreshold: 75,
      }),
    );
    const dialog = screen.getByRole("dialog", { name: "Replace moderator" });
    fireEvent.change(within(dialog).getByLabelText("Provider"), { target: { value: "b" } });
    fireEvent.change(within(dialog).getByLabelText("About this agent"), {
      target: { value: "Decides each message." },
    });
    await settle(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: "Replace moderator" })),
    );
    expect(core.calls("setModerator")).toEqual([
      [
        ROOM_ID,
        {
          name: "moderator",
          settings: {
            provider: "b",
            model: null,
            effort: null,
            about: "Decides each message.",
            prompt: MODERATOR_PROMPT,
            contextPolicy: "restart",
            compactThreshold: 75,
          },
        },
      ],
    ]);
    await settle(() =>
      core.reject(
        "setModerator",
        new CoreError("internal", "the hub step set_moderator is not implemented"),
      ),
    );
    expect(within(dialog).getByRole("alert").textContent).toBe(
      "The moderator was not replaced: the hub step set_moderator is not implemented",
    );
    expect(screen.getByRole("dialog", { name: "Replace moderator" })).toBe(dialog);
  });

  test("Edit sends edit_member and closes after the answer", async () => {
    const { core, screen } = await startRoom();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    await settle(() =>
      core.resolve("getMemberSettings", {
        role: "implementer",
        about: "",
        prompt: "Fix bugs.",
        model: null,
        effort: null,
        permissionPreset: "full_auto",
        contextPolicy: "compact",
        compactThreshold: 75,
      }),
    );
    const dialog = screen.getByRole("dialog", { name: "Edit impl" });
    fireEvent.change(within(dialog).getByLabelText("Prompt"), { target: { value: "Fix more." } });
    // Issue #428 (review of PR #430): the typed description reaches the core.
    fireEvent.change(within(dialog).getByLabelText("About this agent"), {
      target: { value: "Fixes the failing tests." },
    });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save" })));
    expect(core.calls("editMember")).toEqual([
      [
        "impl",
        {
          role: "implementer",
          about: "Fixes the failing tests.",
          prompt: "Fix more.",
          model: null,
          effort: null,
          permissionPreset: "full_auto",
          contextPolicy: "compact",
          compactThreshold: 75,
        },
        // Phone issue 1.3: the preset that `get_member_settings` gave.
        "full_auto",
      ],
    ]);
    // Busy until the answer.
    expect(within(dialog).getByRole("button", { name: "Saving…" })).toBeTruthy();
    await settle(() => core.resolve("editMember", member("impl")));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("Add agent sends add_member", async () => {
    const { core, screen } = await startRoom();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const dialog = screen.getByRole("dialog", { name: "Add agent" });
    fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "tester" } });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Add agent" })));
    expect(core.calls("addMember")).toHaveLength(1);
    expect(core.calls("addMember")[0]?.[0]).toBe(ROOM_ID);
    expect(core.calls("addMember")[0]?.[1].agent.name).toBe("tester");
    await settle(() => core.reject("addMember", new CoreError("invalid", "the name is in use")));
    expect(within(dialog).getByRole("alert").textContent).toBe(
      "The agent was not added: the name is in use",
    );
  });
});
