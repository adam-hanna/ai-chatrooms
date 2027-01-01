// The New room wizard with the real controller and the fake core
// (docs/design-m5.md, sections 13.3, 14 and 15.1; issue 4.2): the whole flow
// to `create_room` with a moderator, a template save and use, a template of
// an earlier version with no moderator, and the role default of the
// moderator that the settings page saves and the wizard then uses. The room
// view after the create is not the subject: its parts are test doubles.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { App } from "../../App";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewRoom } from "../../bindings/NewRoom";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoomTemplate } from "../../bindings/RoomTemplate";
import { AGENT_DEFAULTS, FakeCore, INFO } from "../../state/fakeCore";
import { flushPromises, HUMAN, member, provider, snapshot } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { MODERATOR_ABOUT } from "../agentForm/rolePresets";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import { DEFAULT_MODERATOR_PROMPT } from "./draft";

vi.mock("../timeline/Timeline", async () => ({
  Timeline: (await import("../room/testDoubles")).TimelineDouble,
}));
vi.mock("../composer/Composer", async () => ({
  Composer: (await import("../room/testDoubles")).ComposerDouble,
}));
vi.mock("../members/MembersPanel", async () => ({
  MembersPanel: (await import("../room/testDoubles")).MembersPanelDouble,
}));

failOnConsoleErrors();

afterEach(async () => {
  cleanup();
  await flushPromises();
});

const MODELS: ModelOptions = {
  models: [
    { id: "big", displayName: "Big", isDefault: true, effortLevels: ["low", "high"] },
    { id: "fast", displayName: "Fast", isDefault: false, effortLevels: ["low", "medium"] },
  ],
  fromFallback: false,
};

const PROVIDERS = [
  provider("a", { displayName: "Alpha CLI" }),
  provider("b", { displayName: "Beta CLI", moderatorDefault: { model: "fast", effort: "medium" } }),
];

const REPO: RepoInfo = {
  path: "/repo",
  isGit: true,
  missing: false,
  toplevel: "/repo",
  branch: "main",
  branches: ["main"],
  dirty: false,
  error: null,
};

/** Answers each read that the wizard and its dialogs make: models, the folder, the trust. */
async function answerReads(core: FakeCore): Promise<void> {
  for (let round = 0; round < 5; round += 1) {
    await settle(() => {
      while (core.calls("listModels").length > 0) core.resolve("listModels", MODELS);
      while (core.calls("inspectRepo").length > 0) core.resolve("inspectRepo", REPO);
      while (core.calls("getRepoTrust").length > 0) {
        const path = core.calls("getRepoTrust")[0]?.[0] ?? "/repo";
        core.resolve("getRepoTrust", {
          path,
          root: path,
          trusted: false,
          settings: [],
          instructions: [],
        });
      }
    });
  }
}

/** Starts the app with no room: the wizard shows. */
async function startApp(core = new FakeCore()): Promise<FakeCore> {
  render(<App api={core.api} />);
  await settle(() => core.listen());
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", PROVIDERS);
    core.resolve("listRooms", []);
  });
  await answerReads(core);
  screen.getByRole("heading", { name: "New room" });
  return core;
}

function field(label: string, container: HTMLElement = document.body): HTMLInputElement {
  return within(container).getByLabelText<HTMLInputElement>(label);
}

function moderatorRow(): HTMLElement {
  return within(screen.getByRole("region", { name: "2. Moderator" })).getByRole("listitem");
}

async function fillRoom(core: FakeCore): Promise<void> {
  fireEvent.change(field("Room name"), { target: { value: "Parser" } });
  fireEvent.change(field("Repository path"), { target: { value: "/repo" } });
  fireEvent.blur(field("Repository path"));
  await answerReads(core);
}

async function addAgent(core: FakeCore, name: string): Promise<void> {
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
  await answerReads(core);
  const box = screen.getByRole("dialog", { name: "Add agent" });
  fireEvent.change(field("Name", box), { target: { value: name } });
  await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Add agent" })));
}

test("the whole flow to create_room with a moderator, and two clicks send one command", async () => {
  const core = await startApp();
  expect(moderatorRow().textContent).toContain("Alpha CLI · Provider default · Low");
  // The user sets the moderator: a provider with a catalog suggestion.
  await settle(() =>
    fireEvent.click(within(moderatorRow()).getByRole("button", { name: "Edit moderator" })),
  );
  const box = screen.getByRole("dialog", { name: "Edit moderator" });
  await settle(() =>
    fireEvent.change(within(box).getByLabelText("Provider"), { target: { value: "b" } }),
  );
  await answerReads(core);
  expect(within(box).getByLabelText<HTMLSelectElement>("Model").value).toBe("fast");
  await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
  expect(moderatorRow().textContent).toContain("Beta CLI · fast · Medium");

  await fillRoom(core);
  await addAgent(core, "impl");
  const startButton = screen.getByRole("button", { name: "Start" });
  fireEvent.click(startButton);
  fireEvent.click(startButton);
  await settle();
  expect(core.calls("createRoom")).toHaveLength(1);
  const spec = core.calls("createRoom")[0]?.[0] as NewRoom;
  expect(spec.moderator).toEqual({
    name: "moderator",
    settings: {
      provider: "b",
      model: "fast",
      effort: "medium",
      about: MODERATOR_ABOUT,
      prompt: DEFAULT_MODERATOR_PROMPT,
      contextPolicy: AGENT_DEFAULTS.moderatorPolicy,
      compactThreshold: AGENT_DEFAULTS.compactThreshold,
    },
  });
  expect(spec.agents.map((agent) => [agent.name, agent.isModerator, agent.model])).toEqual([
    ["impl", false, null],
  ]);
  expect(spec.agents[0]?.contextPolicy).toBe(AGENT_DEFAULTS.workerPolicy);
  await settle(() => core.resolve("createRoom", snapshot([HUMAN, member("impl")])));
  expect(screen.queryByRole("heading", { name: "New room" })).toBeNull();
});

test("a refusal of create_room keeps the wizard open with the error", async () => {
  const core = await startApp();
  await fillRoom(core);
  await addAgent(core, "impl");
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
  await settle(() =>
    core.reject("createRoom", {
      kind: "invalid",
      message: "the prompts of the room have 70000 bytes; the limit is 65536",
    }),
  );
  expect(screen.getByRole("heading", { name: "New room" })).toBeTruthy();
  expect(screen.getByRole("alert").textContent).toBe(
    "The core refused the room: the prompts of the room have 70000 bytes; the limit is 65536",
  );
});

test("a template save keeps the moderator, and Use of it fills the moderator step", async () => {
  const core = await startApp();
  await fillRoom(core);
  await addAgent(core, "impl");
  await settle(() =>
    fireEvent.click(within(moderatorRow()).getByRole("button", { name: "Edit moderator" })),
  );
  const box = screen.getByRole("dialog", { name: "Edit moderator" });
  fireEvent.change(field("Name", box), { target: { value: "chair" } });
  await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
  const save = screen.getByRole("dialog", { name: "Save as template" });
  fireEvent.change(field("Template name", save), { target: { value: "Pair" } });
  await settle(() => fireEvent.click(within(save).getByRole("button", { name: "Save" })));
  const [name, spec, replace] = core.calls("saveTemplate")[0] ?? [];
  expect([name, replace]).toEqual(["Pair", false]);
  const saved = spec as NewRoom;
  expect(saved.moderator?.name).toBe("chair");
  await settle(() =>
    core.resolve("saveTemplate", { id: "t9", name: "Pair", agentCount: 1, brief: "" }),
  );

  // Use: `get_template` gives the M5 form back.
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
  expect(core.calls("getTemplate")).toEqual([["t9"]]);
  const template: RoomTemplate = {
    id: "t9",
    name: "Pair",
    spec: {
      ...saved,
      moderator: saved.moderator === null ? null : { ...saved.moderator, name: "judge" },
    },
  };
  await settle(() => core.resolve("getTemplate", template));
  await answerReads(core);
  expect(moderatorRow().textContent).toContain("judge");
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
  expect((core.calls("createRoom")[0]?.[0] as NewRoom | undefined)?.moderator?.name).toBe("judge");
});

test("a template of an earlier version with no moderator gets the defaults", async () => {
  const core = new FakeCore();
  core.manual("listTemplates");
  render(<App api={core.api} />);
  await settle(() => core.listen());
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", PROVIDERS);
    core.resolve("listRooms", []);
  });
  await settle(() => {
    while (core.calls("listTemplates").length > 0) {
      core.resolve("listTemplates", [{ id: "old", name: "Old pair", agentCount: 1, brief: "" }]);
    }
  });
  await answerReads(core);
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
  const old: NewRoom = {
    fullAuto: false,
    name: "Old",
    brief: "",
    repoPath: "/repo",
    baseBranch: null,
    settings: DEFAULT_ROOM_SETTINGS,
    agents: [
      {
        name: "impl",
        role: "implementer",
        about: "",
        provider: "a",
        model: null,
        effort: null,
        prompt: "Write code.",
        isModerator: false,
        worktree: false,
        permissionPreset: "ask",
        contextPolicy: null,
        compactThreshold: null,
      },
    ],
    moderator: null,
  };
  await settle(() => core.resolve("getTemplate", { id: "old", name: "Old pair", spec: old }));
  await answerReads(core);
  expect(moderatorRow().textContent).toContain("moderator");
  expect(moderatorRow().textContent).toContain("Alpha CLI · Provider default · Low");
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
  const spec = core.calls("createRoom")[0]?.[0] as NewRoom;
  expect(spec.moderator?.settings).toMatchObject({ provider: "a", model: null, effort: "low" });
});

test("the settings save the role default of the moderator, and the wizard then uses it", async () => {
  const core = new FakeCore();
  core.manual("setAgentDefaults");
  await startApp(core);
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
  await answerReads(core);
  const row = screen.getByRole("group", { name: "Moderator (each new room)" });
  await settle(() =>
    fireEvent.change(within(row).getByLabelText("Provider for moderator"), {
      target: { value: "a" },
    }),
  );
  await answerReads(core);
  fireEvent.change(within(row).getByLabelText("Model for moderator"), {
    target: { value: "fast" },
  });
  fireEvent.change(within(row).getByLabelText("Effort for moderator"), {
    target: { value: "medium" },
  });
  const group = screen.getByRole("group", { name: "Defaults for new agents" });
  await settle(() => fireEvent.click(within(group).getByRole("button", { name: "Save" })));
  const sent = core.calls("setAgentDefaults")[0]?.[0];
  expect(sent?.roles).toEqual({ moderator: { provider: "a", model: "fast", effort: "medium" } });
  await settle(() => core.resolve("setAgentDefaults", sent ?? AGENT_DEFAULTS));
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
  if (screen.queryByRole("heading", { name: "New room" }) === null) {
    const main = screen.getByRole("main");
    await settle(() => fireEvent.click(within(main).getByRole("button", { name: "New room" })));
  }
  await answerReads(core);
  expect(moderatorRow().textContent).toContain("Alpha CLI · fast · Medium");
});
