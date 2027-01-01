// The New room wizard (PRD F1; docs/design-m2.md, sections 10 and 11.5;
// docs/design-m5.md, sections 13.3, 14 and 15.1): the room step, the
// moderator step, the agent rows with the agent dialog, the guardrails and
// the templates. The tests of the whole flow with the controller and the
// fake core are in `Wizard.core.test.tsx`.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ModelOption } from "../../bindings/ModelOption";
import type { NewModerator } from "../../bindings/NewModerator";
import type { NewRoom } from "../../bindings/NewRoom";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RepoTrustInfo } from "../../bindings/RepoTrustInfo";
import type { RoomTemplate } from "../../bindings/RoomTemplate";
import type { TemplateFile } from "../../bindings/TemplateFile";
import type { TemplateSummary } from "../../bindings/TemplateSummary";
import { CoreError } from "../../core/errors";
import { deferred, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { MODERATOR_MODEL_HINT } from "../agentForm/moderatorStart";
import { ROOM_PROMPT_LIMIT_BYTES } from "../agentForm/promptSize";
import { MODERATOR_ABOUT, rolePreset } from "../agentForm/rolePresets";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { FULL_AUTO_WARNING } from "../members/PresetWarningBadge";
import { FULL_AUTO_NEW_AGENT_NOTE } from "../roomSettings/FullAutoSwitch";
import { ROUTING_TIMEOUT_LABEL } from "../roomSettings/form";
import { DEFAULT_ROOM_SETTINGS, SETTINGS_LIMITS } from "../roomSettings/limits";
import { CHANGED_ELSEWHERE, CLOSE_LINE, USE_NEW_VALUES } from "../settings/ChangedLine";
import { APPLIES_AT_START, TRUST_LABEL } from "../trust/RepoTrust";
import type { WizardApi } from "./api";
import {
  DEFAULT_MODERATOR_PROMPT,
  MAX_AGENTS,
  MAX_OTHER_AGENTS,
  MISSING_FOLDER_ERROR,
} from "./draft";
import {
  AGENT_STEP_HINT,
  MISSING_FOLDER_TEXT,
  MODERATOR_STEP_HINT,
  NO_WORKTREE_TEXT,
  START_HELD_TEXT,
  Wizard,
  type WizardProps,
} from "./Wizard";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const READY_A = provider("a", { displayName: "Alpha CLI" });
const READY_B = provider("b", { displayName: "Beta CLI" });

const MODELS: ModelOption[] = [
  { id: "big", displayName: "Big", isDefault: true, effortLevels: ["low", "high"] },
  { id: "fast", displayName: "Fast", isDefault: false, effortLevels: ["low", "medium"] },
  { id: "flat", displayName: "Flat", isDefault: false, effortLevels: [] },
];

function repoInfo(change: Partial<RepoInfo> = {}): RepoInfo {
  return {
    path: "/repo",
    isGit: true,
    missing: false,
    toplevel: "/repo",
    branch: "main",
    branches: ["develop", "main"],
    dirty: false,
    error: null,
    ...change,
  };
}

const NOT_GIT = repoInfo({
  isGit: false,
  toplevel: null,
  branch: null,
  branches: [],
  error: "fatal: not a git repository",
});

const CHAIR: NewModerator = {
  name: "chair",
  settings: {
    provider: "b",
    model: "fast",
    effort: "medium",
    about: "",
    prompt: "Keep the room on the brief.",
    contextPolicy: "compact",
    compactThreshold: 80,
  },
};

const TEMPLATE_SPEC: NewRoom = {
  fullAuto: false,
  name: "Parser",
  brief: "Write a parser.",
  repoPath: "/repo",
  baseBranch: "develop",
  settings: { ...DEFAULT_ROOM_SETTINGS, depthCap: 5, turnBudget: 200, waitingPerAgent: 9 },
  agents: [
    {
      name: "lead",
      role: "implementer",
      about: "",
      provider: "a",
      model: "big",
      effort: "low",
      prompt: "Lead the work.",
      isModerator: false,
      worktree: false,
      permissionPreset: "full_auto",
      contextPolicy: null,
      compactThreshold: null,
    },
    {
      name: "impl",
      role: "implementer",
      about: "",
      provider: "b",
      model: null,
      effort: null,
      prompt: "Write code.",
      isModerator: false,
      worktree: true,
      permissionPreset: "full_auto",
      contextPolicy: null,
      compactThreshold: null,
    },
  ],
  moderator: CHAIR,
};

const TEMPLATE: RoomTemplate = { id: "t1", name: "Review pair", spec: TEMPLATE_SPEC };
const SUMMARY: TemplateSummary = { id: "t1", name: "Review pair", agentCount: 2, brief: "b" };

function makeApi(change: Partial<WizardApi> = {}) {
  return {
    inspectRepo: vi.fn(change.inspectRepo ?? (() => Promise.resolve(repoInfo()))),
    listModels: vi.fn(
      change.listModels ?? (() => Promise.resolve({ models: MODELS, fromFallback: false })),
    ),
    getTemplate: vi.fn(change.getTemplate ?? (() => Promise.resolve(TEMPLATE))),
    saveTemplate: vi.fn(
      change.saveTemplate ??
        ((name: string, spec: NewRoom) =>
          Promise.resolve({ id: "t2", name, agentCount: spec.agents.length, brief: spec.brief })),
    ),
    deleteTemplate: vi.fn(change.deleteTemplate ?? (() => Promise.resolve())),
    importTemplateFile: vi.fn(change.importTemplateFile ?? (() => Promise.resolve(null))),
    exportTemplateFile: vi.fn(change.exportTemplateFile ?? (() => Promise.resolve(null))),
    getRepoTrust: vi.fn(
      change.getRepoTrust ?? ((path: string) => Promise.resolve(trustInfo(path, false))),
    ),
    setRepoTrust: vi.fn(
      change.setRepoTrust ??
        ((path: string, trusted: boolean) => Promise.resolve(trustInfo(path, trusted))),
    ),
  };
}

/** The answer of `get_repo_trust` for a repository with no settings files. */
function trustInfo(path: string, trusted: boolean): RepoTrustInfo {
  return { path, root: path, trusted, settings: [], instructions: [] };
}

function renderWizard(props: Partial<WizardProps> & { api?: ReturnType<typeof makeApi> } = {}) {
  const api = props.api ?? makeApi();
  const onCreate = vi.fn(props.onCreate ?? (() => Promise.resolve()));
  const onCancel = vi.fn();
  const view = render(
    <Wizard
      providers={props.providers ?? [READY_A, READY_B]}
      templates={props.templates ?? []}
      api={api}
      onCreate={onCreate}
      onCancel={onCancel}
      initialView={props.initialView}
      defaults={props.defaults}
      roomDefaults={props.roomDefaults}
    />,
  );
  return { ...view, api, onCreate, onCancel };
}

function text(label: string, container: HTMLElement = document.body): HTMLInputElement {
  const element = within(container).getByLabelText(label);
  if (!(element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement)) {
    throw new Error(`${label} is not a text field`);
  }
  return element as HTMLInputElement;
}

function dialog(name: string): HTMLElement {
  return screen.getByRole("dialog", { name });
}

function row(name: string): HTMLElement {
  return screen.getByRole("listitem", { name });
}

function moderatorRow(): HTMLElement {
  const section = screen.getByRole("region", { name: "2. Moderator" });
  return within(section).getByRole("listitem");
}

async function fillRoom(path = "/repo"): Promise<void> {
  fireEvent.change(text("Room name"), { target: { value: "Parser" } });
  fireEvent.change(text("Brief"), { target: { value: "Write a parser." } });
  fireEvent.change(text("Repository path"), { target: { value: path } });
  fireEvent.blur(text("Repository path"));
  await settle();
}

function typePath(value: string): void {
  fireEvent.change(text("Repository path"), { target: { value } });
}

/** Types a path and leaves the field, so that the wizard checks it. */
async function leavePath(value: string): Promise<void> {
  typePath(value);
  await settle(() => fireEvent.blur(text("Repository path")));
}

/** Opens Add agent, fills the dialog and adds the agent. */
async function addAgent(
  name: string,
  change: {
    role?: string;
    about?: string;
    prompt?: string;
    preset?: string;
    worktree?: boolean;
  } = {},
): Promise<void> {
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
  const box = dialog("Add agent");
  fireEvent.change(text("Name", box), { target: { value: name } });
  if (change.role !== undefined) {
    fireEvent.change(text("Role", box), { target: { value: change.role } });
  }
  if (change.about !== undefined) {
    fireEvent.change(text("About this agent", box), { target: { value: change.about } });
  }
  if (change.prompt !== undefined) {
    fireEvent.change(text("Prompt", box), { target: { value: change.prompt } });
  }
  if (change.preset !== undefined) {
    fireEvent.change(within(box).getByLabelText("Permission preset"), {
      target: { value: change.preset },
    });
  }
  const toggle = within(box).getByRole<HTMLInputElement>("checkbox", { name: "Own git worktree" });
  if (change.worktree !== undefined && toggle.checked !== change.worktree) fireEvent.click(toggle);
  await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Add agent" })));
}

async function start(): Promise<void> {
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
}

function lastSpec(onCreate: ReturnType<typeof renderWizard>["onCreate"]): NewRoom {
  const call = onCreate.mock.calls.at(-1);
  if (call === undefined) throw new Error("onCreate was not called");
  return call[0];
}

function errorItems(): (string | null)[] {
  const summary = screen.getByText("Correct these fields:").parentElement as HTMLElement;
  return within(summary)
    .getAllByRole("listitem")
    .map((item) => item.textContent);
}

// The fields of a generated binding type, read from src/bindings/.
const bindings = import.meta.glob<string>(
  [
    "../../bindings/NewRoom.ts",
    "../../bindings/NewAgent.ts",
    "../../bindings/RoomSettings.ts",
    "../../bindings/ModeratorSettings.ts",
  ],
  { query: "?raw", import: "default", eager: true },
);

function bindingFields(name: string): string[] {
  const source = bindings[`../../bindings/${name}.ts`];
  if (source === undefined) throw new Error(`no binding ${name}`);
  const code = source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
  const body = code.slice(code.indexOf("= {") + 3, code.lastIndexOf("}"));
  return body
    .split(",")
    .map((part) => part.split(":")[0]?.trim() ?? "")
    .filter((field) => field.length > 0)
    .sort();
}

/** Checks a spec against the bindings and the rules of `hub/validate.rs` with the gate. */
function expectAcceptedSpec(spec: NewRoom, providerIds: string[]): void {
  const json = JSON.parse(JSON.stringify(spec)) as Record<string, unknown>;
  expect(Object.keys(json).sort()).toEqual(bindingFields("NewRoom"));
  expect(Object.keys(spec.settings).sort()).toEqual(bindingFields("RoomSettings"));
  for (const agent of spec.agents) {
    expect(Object.keys(agent).sort()).toEqual(bindingFields("NewAgent"));
    expect(agent.name).toMatch(/^[a-z0-9-]{1,24}$/);
    expect(["all", "human"]).not.toContain(agent.name);
    expect(providerIds).toContain(agent.provider);
    expect(agent.isModerator).toBe(false);
    expect(agent.model).not.toBe("");
  }
  // A room is never created without a moderator (design-m5 13.1).
  const moderator = spec.moderator;
  expect(moderator).not.toBeNull();
  if (moderator === null) return;
  expect(Object.keys(moderator.settings).sort()).toEqual(bindingFields("ModeratorSettings"));
  expect(moderator.name).toMatch(/^[a-z0-9-]{1,24}$/);
  expect(providerIds).toContain(moderator.settings.provider);
  expect(moderator.settings.model).not.toBe("");
  const names = [...spec.agents.map((agent) => agent.name), moderator.name];
  expect(new Set(names).size).toBe(names.length);
  expect(spec.agents.length).toBeGreaterThan(0);
  expect(spec.agents.length + 1).toBeLessThanOrEqual(MAX_AGENTS);
  expect(spec.name.trim()).toBe(spec.name);
  expect(spec.repoPath.startsWith("/")).toBe(true);
  for (const [key, range] of Object.entries(SETTINGS_LIMITS)) {
    const value = spec.settings[key as keyof typeof spec.settings];
    if (value === null) continue;
    expect(value).toBeGreaterThanOrEqual(range.min);
    expect(value).toBeLessThanOrEqual(range.max);
  }
}

/** The moderator of a new wizard with the built-in defaults and the model list `MODELS`. */
const START_MODERATOR: NewModerator = {
  name: "moderator",
  settings: {
    provider: "a",
    model: null,
    effort: "low",
    about: MODERATOR_ABOUT,
    prompt: DEFAULT_MODERATOR_PROMPT,
    // Start sends the policy and the threshold of the defaults (review of PR #413).
    contextPolicy: BUILT_IN_DEFAULTS.moderatorPolicy,
    compactThreshold: BUILT_IN_DEFAULTS.compactThreshold,
  },
};

describe("a new room from scratch", () => {
  test("the wizard has a moderator with the defaults and starts with no edit of it", async () => {
    const { api, onCreate } = renderWizard();
    await settle();
    expect(screen.getByText(MODERATOR_STEP_HINT)).toBeTruthy();
    expect(screen.getByText(AGENT_STEP_HINT)).toBeTruthy();
    // The model list of the provider of the moderator gives its start values.
    expect(api.listModels).toHaveBeenCalledWith("a", false);
    expect(moderatorRow().textContent).toContain("moderator");
    expect(moderatorRow().textContent).toContain("Alpha CLI · Provider default · Low");
    await fillRoom();
    expect(api.inspectRepo).toHaveBeenCalledWith("/repo");
    await addAgent("impl", { role: "implementer" });
    await addAgent("reviewer", { role: "reviewer", worktree: false });
    fireEvent.change(screen.getByLabelText("Base branch"), { target: { value: "develop" } });
    await start();

    expect(onCreate).toHaveBeenCalledTimes(1);
    const spec = lastSpec(onCreate);
    expectAcceptedSpec(spec, ["a", "b"]);
    expect(spec).toEqual({
      name: "Parser",
      brief: "Write a parser.",
      repoPath: "/repo",
      baseBranch: "develop",
      settings: DEFAULT_ROOM_SETTINGS,
      moderator: START_MODERATOR,
      fullAuto: false,
      agents: [
        {
          name: "impl",
          role: "implementer",
          about: rolePreset("implementer")?.about,
          provider: "a",
          model: null,
          effort: null,
          prompt: rolePreset("implementer")?.prompt,
          isModerator: false,
          worktree: true,
          permissionPreset: "edit_worktree",
          contextPolicy: BUILT_IN_DEFAULTS.workerPolicy,
          compactThreshold: BUILT_IN_DEFAULTS.compactThreshold,
        },
        {
          name: "reviewer",
          role: "reviewer",
          about: rolePreset("reviewer")?.about,
          provider: "b",
          model: null,
          effort: null,
          prompt: rolePreset("reviewer")?.prompt,
          isModerator: false,
          worktree: false,
          permissionPreset: "edit_worktree",
          contextPolicy: BUILT_IN_DEFAULTS.workerPolicy,
          compactThreshold: BUILT_IN_DEFAULTS.compactThreshold,
        },
      ],
    });
  });

  test("the rows show the facts of each agent; Edit opens the dialog and Done takes its result", async () => {
    renderWizard();
    await settle();
    await fillRoom();
    await addAgent("impl", { role: "implementer", preset: "full_auto" });
    const impl = row("impl");
    expect(impl.textContent).toContain("implementer · Alpha CLI · Provider default · CLI default");
    expect(impl.textContent).toContain("Own worktree");
    expect(
      within(impl).getByText("Full auto: this agent runs commands without asking"),
    ).toBeTruthy();
    // Edit: the dialog of the row, with a copy of the agent.
    const edit = within(impl).getByRole("button", { name: "Edit impl" });
    await settle(() => fireEvent.click(edit));
    const box = dialog("Edit impl");
    expect(document.activeElement).toBe(text("Name", box));
    expect(within(box).queryByRole("checkbox", { name: "Moderator" })).toBeNull();
    fireEvent.change(within(box).getByLabelText("Model"), { target: { value: "fast" } });
    // The row does not change before Done.
    expect(row("impl").textContent).toContain("Provider default");
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(row("impl").textContent).toContain("Alpha CLI · fast");
    expect(document.activeElement).toBe(
      within(row("impl")).getByRole("button", { name: "Edit impl" }),
    );
  });

  test("Cancel of the dialog with a change asks, and Discard keeps the agent as it was", async () => {
    renderWizard();
    await settle();
    await addAgent("impl");
    await settle(() =>
      fireEvent.click(within(row("impl")).getByRole("button", { name: "Edit impl" })),
    );
    const box = dialog("Edit impl");
    fireEvent.change(text("Role", box), { target: { value: "tester" } });
    fireEvent.click(within(box).getByRole("button", { name: "Cancel" }));
    expect(within(box).getByText("Discard your changes?")).toBeTruthy();
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Discard" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(row("impl").textContent).not.toContain("tester");
  });

  test("Add agent with errors keeps the dialog open and shows the errors there", async () => {
    renderWizard();
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const box = dialog("Add agent");
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Add agent" })));
    expect(dialog("Add agent")).toBe(box);
    expect(within(box).getByText("Enter a name.")).toBeTruthy();
    // The name of the moderator is taken (design-m5 15.1).
    fireEvent.change(text("Name", box), { target: { value: "moderator" } });
    expect(within(box).getByText('Another agent has the name "moderator".')).toBeTruthy();
    fireEvent.change(text("Name", box), { target: { value: "impl" } });
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Add agent" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(row("impl")).toBeTruthy();
  });

  test("a room has 1 to 11 agents and the moderator; Remove removes a row", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await fillRoom();
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    expect(errorItems()).toContain("Agents: Add one agent or more.");
    for (let count = 1; count <= MAX_OTHER_AGENTS; count += 1) {
      await addAgent(`agent-${count}`);
    }
    expect(MAX_OTHER_AGENTS).toBe(11);
    const add = screen.getByRole<HTMLButtonElement>("button", { name: "Add agent" });
    expect(add.disabled).toBe(true);
    // The dialog cannot give the focus back to the disabled button: the Edit
    // button of the new row has it (review of PR #418, P2-1).
    expect(document.activeElement).toBe(
      within(row(`agent-${MAX_OTHER_AGENTS}`)).getByRole("button", {
        name: `Edit agent-${MAX_OTHER_AGENTS}`,
      }),
    );
    expect(screen.getByText("A room has at most 11 agents and the moderator.")).toBeTruthy();
    fireEvent.click(within(row("agent-1")).getByRole("button", { name: "Remove agent-1" }));
    expect(screen.queryByRole("listitem", { name: "agent-1" })).toBeNull();
    expect(add.disabled).toBe(false);
    expect(document.activeElement).toBe(add);
    await addAgent("agent-12");
    await start();
    expect(lastSpec(onCreate).agents).toHaveLength(11);
  });

  test("Start with errors shows each error and sends nothing", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await addAgent("impl");
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    const summary = screen.getByText("Correct these fields:").parentElement as HTMLElement;
    expect(document.activeElement).toBe(summary);
    expect(errorItems()).toEqual([
      "Room name: Enter a room name.",
      "Repository path: Enter the path of the repository.",
    ]);
  });

  test("the empty agent step says what to do", async () => {
    renderWizard();
    await settle();
    const agents = screen.getByRole("region", { name: "3. Agents" });
    expect(within(agents).getByText("No agents yet. Add one agent or more.")).toBeTruthy();
    await fillRoom();
    await start();
    // After Start the error replaces the line.
    expect(within(agents).queryByText("No agents yet. Add one agent or more.")).toBeNull();
    expect(within(agents).getByText("Add one agent or more.")).toBeTruthy();
  });

  test("a template of an earlier version with twelve agents: Start asks to remove one", async () => {
    const agent = TEMPLATE_SPEC.agents[1] as NewRoom["agents"][0];
    const api = makeApi({
      getTemplate: () =>
        Promise.resolve({
          ...TEMPLATE,
          spec: {
            ...TEMPLATE_SPEC,
            agents: Array.from({ length: MAX_AGENTS }, (_, index) => ({
              ...agent,
              name: `agent-${index + 1}`,
            })),
            moderator: null,
          },
        }),
    });
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    expect(errorItems()).toEqual([
      "Agents: A room has at most 11 agents and the moderator. Remove 1.",
    ]);
    fireEvent.click(within(row("agent-12")).getByRole("button", { name: "Remove agent-12" }));
    await start();
    expect(lastSpec(onCreate).agents).toHaveLength(MAX_OTHER_AGENTS);
  });

  test("an agent that arrives with the moderator flag goes to the core with no flag", async () => {
    const marked = { ...(TEMPLATE_SPEC.agents[0] as NewRoom["agents"][0]), isModerator: true };
    const api = makeApi({
      getTemplate: () =>
        Promise.resolve({
          ...TEMPLATE,
          spec: { ...TEMPLATE_SPEC, agents: [marked] },
        }),
    });
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    await start();
    expect(lastSpec(onCreate).agents.map((agent) => [agent.name, agent.isModerator])).toEqual([
      ["lead", false],
    ]);
    expect(lastSpec(onCreate).moderator?.name).toBe("chair");
  });

  test("an agent with the name of the moderator has the error at its row", async () => {
    const api = makeApi({
      getTemplate: () =>
        Promise.resolve({
          ...TEMPLATE,
          spec: {
            ...TEMPLATE_SPEC,
            agents: [{ ...(TEMPLATE_SPEC.agents[0] as NewRoom["agents"][0]), name: "chair" }],
          },
        }),
    });
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    expect(errorItems()).toEqual(['Agent 1: Another agent has the name "chair".']);
    const agents = screen.getByRole("region", { name: "3. Agents" });
    const chair = within(agents).getByRole("listitem", { name: "chair" });
    expect(chair.textContent).toContain("Has errors");
    // The mark is linked to the Edit button of its row.
    const editChair = within(chair).getByRole("button", { name: "Edit chair" });
    expect(
      document.getElementById(editChair.getAttribute("aria-describedby") ?? "")?.textContent,
    ).toBe(" Has errors");
    expect(moderatorRow().textContent).not.toContain("Has errors");
    // The dialog of the row shows the error at once.
    await settle(() => fireEvent.click(within(chair).getByRole("button", { name: "Edit chair" })));
    expect(
      within(dialog("Edit chair")).getByText('Another agent has the name "chair".'),
    ).toBeTruthy();
  });

  test("the prompt limit counts UTF-8 bytes: exactly 64 KiB starts, one byte more is refused", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await fillRoom();
    // Each prompt is under the core limit of one prompt (32 KiB). "é" has two
    // bytes: the characters of the room are far under 65 536, the bytes are not.
    const wide = "é".repeat(16_000);
    expect(new TextEncoder().encode(wide).length).toBe(32_000);
    const moderatorBytes = new TextEncoder().encode(DEFAULT_MODERATOR_PROMPT).length;
    const rest = ROOM_PROMPT_LIMIT_BYTES - 64_000 - moderatorBytes;
    await addAgent("one", { prompt: wide });
    await addAgent("two", { prompt: wide });
    await addAgent("three", { prompt: "x".repeat(rest + 1) });
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    const error = "The prompts of the room have 64.1 KB. The limit is 64 KB.";
    expect(errorItems()).toEqual([error]);
    const agents = screen.getByRole("region", { name: "3. Agents" });
    expect(within(agents).getByText(error)).toBeTruthy();
    // Exactly 65 536 bytes: accepted.
    await settle(() =>
      fireEvent.click(within(row("three")).getByRole("button", { name: "Edit three" })),
    );
    fireEvent.change(text("Prompt", dialog("Edit three")), { target: { value: "x".repeat(rest) } });
    await settle(() =>
      fireEvent.click(within(dialog("Edit three")).getByRole("button", { name: "Done" })),
    );
    await start();
    expect(onCreate).toHaveBeenCalledTimes(1);
    const spec = lastSpec(onCreate);
    const bytes = [
      ...spec.agents.map((agent) => agent.prompt),
      spec.moderator?.settings.prompt ?? "",
    ]
      .map((prompt) => new TextEncoder().encode(prompt).length)
      .reduce((sum, count) => sum + count, 0);
    expect(bytes).toBe(ROOM_PROMPT_LIMIT_BYTES);
  });

  test("two quick clicks of Start send one command", async () => {
    const creating = deferred<void>();
    const { onCreate } = renderWizard({ onCreate: () => creating.promise });
    await settle();
    await fillRoom();
    await addAgent("impl");
    const form = screen.getByRole("form", { name: "New room" }) as HTMLFormElement;
    fireEvent.submit(form);
    fireEvent.submit(form);
    await settle();
    fireEvent.submit(form);
    await settle();
    expect(onCreate).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Starting…" })).toBeTruthy();
    await settle(() => creating.resolve());
  });

  test("a refusal of the core keeps the wizard open with its message and the values", async () => {
    const { onCreate } = renderWizard({
      onCreate: () =>
        Promise.reject(
          new CoreError(
            "invalid",
            "the provider of the moderator is not a provider of the app; select a provider",
          ),
        ),
    });
    await settle();
    await fillRoom();
    await addAgent("impl");
    await start();
    expect(onCreate).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("alert").textContent).toBe(
      "The core refused the room: the provider of the moderator is not a provider of the app; select a provider",
    );
    expect(text("Room name").value).toBe("Parser");
    expect(row("impl")).toBeTruthy();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Start" }).disabled).toBe(false);
  });

  test("the guardrails step has the M5 limits and the new label of the time limit", async () => {
    const { onCreate } = renderWizard();
    await settle();
    expect(screen.getByRole("heading", { name: "4. Guardrails" })).toBeTruthy();
    expect(text(ROUTING_TIMEOUT_LABEL).value).toBe(
      String(DEFAULT_ROOM_SETTINGS.routingTimeoutSecs),
    );
    expect(screen.queryByLabelText("Routing timeout (seconds)")).toBeNull();
    await fillRoom();
    await addAgent("impl");
    fireEvent.change(text("Moderator turns in one hour"), { target: { value: "601" } });
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    expect(errorItems()).toEqual([
      "Moderator turns in one hour: Enter a whole number from 1 to 600.",
    ]);
    const details = text("Moderator turns in one hour").closest("details") as HTMLDetailsElement;
    expect(details.open).toBe(true);
    fireEvent.change(text("Moderator turns in one hour"), { target: { value: "30" } });
    fireEvent.change(text("Waiting messages for each agent"), { target: { value: "50" } });
    await start();
    expect(lastSpec(onCreate).settings).toEqual({
      ...DEFAULT_ROOM_SETTINGS,
      moderatorTurnsPerHour: 30,
      waitingPerAgent: 50,
    });
  });

  test("a typo in the turn budget is refused, not read as no budget (review of PR #259)", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await fillRoom();
    await addAgent("impl");
    // The default turn budget is "no limit" (issue #447): the box goes off first.
    fireEvent.click(screen.getByRole("checkbox", { name: "Turn budget: no limit" }));
    fireEvent.change(text("Turn budget"), { target: { value: "5oo" } });
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    expect(text("Turn budget").getAttribute("aria-invalid")).toBe("true");
  });

  test("Cancel calls onCancel", async () => {
    const { onCancel } = renderWizard();
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });
});

describe("the moderator step (docs/design-m5.md, sections 13.3 and 14)", () => {
  test("step 1: the role default of moderator in the settings", async () => {
    const defaults: AgentDefaults = {
      ...BUILT_IN_DEFAULTS,
      roles: { moderator: { provider: "b", model: "fast", effort: "medium" } },
    };
    const { onCreate } = renderWizard({ defaults });
    await settle();
    expect(moderatorRow().textContent).toContain("Beta CLI · fast · Medium");
    await fillRoom();
    await addAgent("impl");
    await start();
    expect(lastSpec(onCreate).moderator?.settings).toMatchObject({
      provider: "b",
      model: "fast",
      effort: "medium",
    });
  });

  test("step 1 with a provider that is not usable: the first usable provider", async () => {
    const defaults: AgentDefaults = {
      ...BUILT_IN_DEFAULTS,
      roles: { moderator: { provider: "b", model: "fast", effort: "medium" } },
    };
    renderWizard({ defaults, providers: [READY_A, { ...READY_B, usable: false }] });
    await settle();
    expect(moderatorRow().textContent).toContain("Alpha CLI · Provider default · Low");
  });

  test("step 2: the suggestion of the catalog, only with a model of the list", async () => {
    const suggesting = provider("a", {
      displayName: "Alpha CLI",
      moderatorDefault: { model: "fast", effort: "medium" },
    });
    renderWizard({ providers: [suggesting, READY_B] });
    await settle();
    expect(moderatorRow().textContent).toContain("Alpha CLI · fast · Medium");
    cleanup();
    // A model that the list does not have: step 3.
    const gone = provider("a", {
      displayName: "Alpha CLI",
      moderatorDefault: { model: "retired", effort: "medium" },
    });
    renderWizard({ providers: [gone, READY_B] });
    await settle();
    expect(moderatorRow().textContent).toContain("Alpha CLI · Provider default · Low");
  });

  test("step 3: the effort low only when the default model has it", async () => {
    const api = makeApi({
      listModels: () =>
        Promise.resolve({
          models: [{ id: "only", displayName: "Only", isDefault: true, effortLevels: ["high"] }],
          fromFallback: false,
        }),
    });
    renderWizard({ api });
    await settle();
    expect(moderatorRow().textContent).toContain("Alpha CLI · Provider default · CLI default");
  });

  test("no usable provider: the row says so and Start refuses", async () => {
    const { onCreate } = renderWizard({ providers: [{ ...READY_A, usable: false }] });
    await settle();
    expect(moderatorRow().textContent).toContain("Choose a provider.");
    await fillRoom();
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    expect(errorItems()).toContain("Choose a provider for the moderator.");
    // One line in the row, not two.
    expect(moderatorRow().textContent).not.toContain("Choose a provider for the moderator.");
  });

  test("a template moderator on a provider that is not usable: the row names it and Start refuses", async () => {
    const notLoggedIn = { ...READY_B, usable: false, credential: "login_needed" as const };
    const { onCreate } = renderWizard({
      providers: [READY_A, notLoggedIn],
      templates: [SUMMARY],
    });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    expect(moderatorRow().textContent).toContain("Beta CLI is not usable.");
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    expect(errorItems()).toContain("Choose a provider for the moderator.");
    expect(
      [...moderatorRow().querySelectorAll(".field-error")].map((line) => line.textContent),
    ).toEqual([" Has errors", "Beta CLI is not usable."]);
    // The agent row of that provider says the same before Start.
    expect(row("impl").textContent).toContain("Beta CLI is not usable.");
  });

  describe("the dialog shows the start values of the row (review of PR #418, P1-1)", () => {
    const SUGGEST_B = provider("b", {
      displayName: "Beta CLI",
      moderatorDefault: { model: "fast", effort: "medium" },
    });

    function rerenderable(defaults: AgentDefaults, api = makeApi()) {
      const props = {
        providers: [READY_A, SUGGEST_B],
        templates: [],
        api,
        onCreate: vi.fn((_spec: NewRoom) => Promise.resolve()),
        onCancel: () => {},
      };
      const view = render(<Wizard {...props} defaults={defaults} />);
      return {
        ...view,
        props,
        api,
        with(next: AgentDefaults) {
          view.rerender(<Wizard {...props} defaults={next} />);
        },
      };
    }

    async function openModerator(): Promise<HTMLElement> {
      await settle(() =>
        fireEvent.click(within(moderatorRow()).getByRole("button", { name: "Edit moderator" })),
      );
      return dialog("Edit moderator");
    }

    async function done(box: HTMLElement): Promise<void> {
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
    }

    const LATE_A: AgentDefaults = {
      ...BUILT_IN_DEFAULTS,
      roles: { moderator: { provider: "a", model: null, effort: null } },
    };

    test.each([
      [
        "A: a role default with a model that the list no longer has",
        { model: "retired", effort: null },
      ],
      [
        "B: a role default with an effort that the model does not have",
        { model: null, effort: "max" },
      ],
    ] as const)("%s", async (_name, change) => {
      const view = rerenderable({
        ...BUILT_IN_DEFAULTS,
        roles: { moderator: { provider: "b", ...change } },
      });
      await settle();
      expect(moderatorRow().textContent).toContain("Beta CLI · fast · Medium");
      const box = await openModerator();
      expect(within(box).getByLabelText<HTMLSelectElement>("Provider").value).toBe("b");
      expect(within(box).getByLabelText<HTMLSelectElement>("Model").value).toBe("fast");
      expect(within(box).getByLabelText<HTMLSelectElement>("Effort").value).toBe("medium");
      await done(box);
      expect(moderatorRow().textContent).toContain("Beta CLI · fast · Medium");
      // Done with no change did not pin the moderator: later defaults still apply.
      view.with(LATE_A);
      await settle();
      expect(moderatorRow().textContent).toContain("Alpha CLI · Provider default · Low");
    });

    test("C: Edit before the first list_models answer; the dialog takes the start values when the list comes", async () => {
      const answers: ((models: ModelOption[]) => void)[] = [];
      const api = makeApi({
        listModels: () =>
          new Promise((resolve) => {
            answers.push((models) => resolve({ models, fromFallback: false }));
          }),
      });
      const view = rerenderable(
        {
          ...BUILT_IN_DEFAULTS,
          roles: { moderator: { provider: "b", model: null, effort: null } },
        },
        api,
      );
      await settle();
      expect(moderatorRow().textContent).toContain("Beta CLI · Provider default · CLI default");
      const box = await openModerator();
      expect(within(box).getByLabelText<HTMLSelectElement>("Model").value).toBe("");
      // The answers of the row and of the dialog come.
      await settle(() => {
        for (const answer of answers.splice(0)) answer(MODELS);
      });
      expect(within(box).getByLabelText<HTMLSelectElement>("Model").value).toBe("fast");
      expect(within(box).getByLabelText<HTMLSelectElement>("Effort").value).toBe("medium");
      // A change of only the prompt does not pin the model.
      fireEvent.change(text("Prompt", box), { target: { value: "Decide fast." } });
      await done(box);
      expect(moderatorRow().textContent).toContain("Beta CLI · fast · Medium");
      view.with(LATE_A);
      await settle(() => {
        for (const answer of answers.splice(0)) answer(MODELS);
      });
      expect(moderatorRow().textContent).toContain("Alpha CLI · Provider default · Low");
      await fillRoom();
      await addAgent("impl");
      await settle(() => {
        for (const answer of answers.splice(0)) answer(MODELS);
      });
      await start();
      expect(lastSpec(view.props.onCreate).moderator?.settings.prompt).toBe("Decide fast.");
    });

    test("C: a field that the user set before the list came stays", async () => {
      const answers: ((models: ModelOption[]) => void)[] = [];
      const api = makeApi({
        listModels: () =>
          new Promise((resolve) => {
            answers.push((models) => resolve({ models, fromFallback: false }));
          }),
      });
      rerenderable(
        {
          ...BUILT_IN_DEFAULTS,
          roles: { moderator: { provider: "b", model: null, effort: null } },
        },
        api,
      );
      await settle();
      const box = await openModerator();
      fireEvent.change(within(box).getByLabelText("Effort"), { target: { value: "high" } });
      await settle(() => {
        for (const answer of answers.splice(0)) answer(MODELS);
      });
      expect(within(box).getByLabelText<HTMLSelectElement>("Model").value).toBe("fast");
      expect(within(box).getByLabelText<HTMLSelectElement>("Effort").value).toBe("high");
      await done(box);
      // A choice of the user: the row takes it and keeps it.
      expect(moderatorRow().textContent).toContain("Beta CLI · fast · High");
    });
  });

  test("Edit opens the moderator dialog; a new provider takes its start values; Done keeps them", async () => {
    const suggesting = provider("b", {
      displayName: "Beta CLI",
      moderatorDefault: { model: "fast", effort: "medium" },
    });
    const { onCreate } = renderWizard({ providers: [READY_A, suggesting] });
    await settle();
    const edit = within(moderatorRow()).getByRole("button", { name: "Edit moderator" });
    await settle(() => fireEvent.click(edit));
    const box = dialog("Edit moderator");
    const providerSelect = within(box).getByLabelText<HTMLSelectElement>("Provider");
    expect(document.activeElement).toBe(providerSelect);
    expect(within(box).getByText(MODERATOR_MODEL_HINT)).toBeTruthy();
    expect(
      within(box).getByText(
        "Permissions: the most limited. The moderator gets no worktree, and the app denies each permission request.",
      ),
    ).toBeTruthy();
    expect(within(box).queryByLabelText("Role")).toBeNull();
    expect(within(box).queryByLabelText("Permission preset")).toBeNull();
    await settle(() => fireEvent.change(providerSelect, { target: { value: "b" } }));
    expect(within(box).getByLabelText<HTMLSelectElement>("Model").value).toBe("fast");
    expect(within(box).getByLabelText<HTMLSelectElement>("Effort").value).toBe("medium");
    // Issue #428 (review of PR #430): a typed description of the moderator
    // reaches the spec, trimmed.
    fireEvent.change(text("About this agent", box), {
      target: { value: "Decides each message.\n" },
    });
    // The name of an agent is taken.
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(moderatorRow().textContent).toContain("Beta CLI · fast · Medium");
    expect(document.activeElement).toBe(
      within(moderatorRow()).getByRole("button", { name: "Edit moderator" }),
    );
    await fillRoom();
    await addAgent("impl", { about: "  Writes the parser." });
    await start();
    expect(lastSpec(onCreate).moderator).toEqual({
      ...START_MODERATOR,
      settings: {
        ...START_MODERATOR.settings,
        provider: "b",
        model: "fast",
        effort: "medium",
        about: "Decides each message.",
      },
    });
    expect(lastSpec(onCreate).agents.map((agent) => agent.about)).toEqual(["Writes the parser."]);
  });

  test("the moderator dialog refuses the name of an agent and keeps its value", async () => {
    renderWizard();
    await settle();
    await addAgent("impl");
    await settle(() =>
      fireEvent.click(within(moderatorRow()).getByRole("button", { name: "Edit moderator" })),
    );
    const box = dialog("Edit moderator");
    fireEvent.change(text("Name", box), { target: { value: "impl" } });
    fireEvent.change(text("Prompt", box), { target: { value: "Decide fast." } });
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
    expect(dialog("Edit moderator")).toBe(box);
    expect(within(box).getByText('Another agent has the name "impl".')).toBeTruthy();
    fireEvent.change(text("Name", box), { target: { value: "judge" } });
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
    expect(moderatorRow().textContent).toContain("judge");
  });

  test("defaults that arrive late fill the moderator until the user set it", async () => {
    const api = makeApi();
    const props = {
      providers: [READY_A, READY_B],
      templates: [],
      api,
      onCreate: vi.fn(() => Promise.resolve()),
      onCancel: () => {},
    };
    const { rerender } = render(<Wizard {...props} />);
    await settle();
    expect(moderatorRow().textContent).toContain("Alpha CLI");
    const late: AgentDefaults = {
      ...BUILT_IN_DEFAULTS,
      roles: { moderator: { provider: "b", model: null, effort: null } },
    };
    rerender(<Wizard {...props} defaults={late} />);
    await settle();
    expect(moderatorRow().textContent).toContain("Beta CLI · Provider default · Low");
    // After Done with a change, the defaults no longer change it.
    await settle(() =>
      fireEvent.click(within(moderatorRow()).getByRole("button", { name: "Edit moderator" })),
    );
    await settle(() =>
      fireEvent.change(within(dialog("Edit moderator")).getByLabelText("Model"), {
        target: { value: "big" },
      }),
    );
    await settle(() =>
      fireEvent.click(within(dialog("Edit moderator")).getByRole("button", { name: "Done" })),
    );
    rerender(
      <Wizard
        {...props}
        defaults={{ ...late, roles: { moderator: { provider: "a", model: null, effort: null } } }}
      />,
    );
    await settle();
    expect(moderatorRow().textContent).toContain("Beta CLI · big · Low");
  });
});

describe("the repository path", () => {
  test("a folder inside a repository becomes the top-level folder, and the wizard says so", async () => {
    const api = makeApi({
      inspectRepo: () => Promise.resolve(repoInfo({ path: "/repo/src" })),
    });
    renderWizard({ api });
    await settle();
    await fillRoom("/repo/src");
    expect(text("Repository path").value).toBe("/repo");
    expect(screen.getByText(/The path that you gave was \/repo\/src\./)).toBeTruthy();
  });

  test("issue #370: after the check, the trust of the repository shows, with no note about a restart", async () => {
    const api = makeApi({
      inspectRepo: () => Promise.resolve(repoInfo({ path: "/repo/src" })),
      getRepoTrust: (path) =>
        Promise.resolve({
          path,
          root: "/repo",
          trusted: false,
          settings: ["Alpha: .alpha/settings.json"],
          instructions: [],
        }),
    });
    renderWizard({ api });
    await settle();
    await fillRoom("/repo/src");
    expect(api.getRepoTrust).toHaveBeenLastCalledWith("/repo");
    const trust = screen.getByRole("checkbox", { name: TRUST_LABEL }) as HTMLInputElement;
    expect(trust.checked).toBe(false);
    expect(screen.queryByText(APPLIES_AT_START)).toBeNull();
    await settle(() => fireEvent.click(trust));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Trust" })));
    expect(api.setRepoTrust).toHaveBeenCalledWith("/repo", true);
  });

  test("a dirty main checkout shows a warning", async () => {
    const api = makeApi({ inspectRepo: () => Promise.resolve(repoInfo({ dirty: true })) });
    renderWizard({ api });
    await settle();
    await fillRoom();
    expect(screen.getByText(/changes that are not committed/)).toBeTruthy();
  });

  test("a folder that is not a git repository disables the worktree of a new agent", async () => {
    const api = makeApi({ inspectRepo: () => Promise.resolve(NOT_GIT) });
    renderWizard({ api });
    await settle();
    await fillRoom("/plain");
    expect(screen.getByText(/^This folder is not a git repository/)).toBeTruthy();
    expect(screen.queryByLabelText("Base branch")).toBeNull();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const toggle = within(dialog("Add agent")).getByRole<HTMLInputElement>("checkbox", {
      name: "Own git worktree",
    });
    expect(toggle.disabled).toBe(true);
    expect(toggle.checked).toBe(false);
  });

  test("an inspect_repo failure shows its message", async () => {
    const api = makeApi({
      inspectRepo: () => Promise.reject(new CoreError("internal", "git did not answer")),
    });
    renderWizard({ api });
    await settle();
    await fillRoom();
    expect(screen.getByText("The folder could not be checked: git did not answer")).toBeTruthy();
  });

  test("Enter in the path field checks the path before the core gets it", async () => {
    const api = makeApi({
      inspectRepo: () => Promise.resolve(repoInfo({ path: "/repo/src" })),
    });
    const { onCreate } = renderWizard({ api });
    await settle();
    await addAgent("impl");
    fireEvent.change(text("Room name"), { target: { value: "Parser" } });
    fireEvent.change(text("Repository path"), { target: { value: "/repo/src" } });
    fireEvent.submit(text("Repository path").closest("form") as HTMLFormElement);
    await settle();
    expect(api.inspectRepo).toHaveBeenCalledWith("/repo/src");
    expect(lastSpec(onCreate).repoPath).toBe("/repo");
  });

  test("a failed check sends no base branch", async () => {
    let fail = false;
    const api = makeApi({
      inspectRepo: () =>
        fail
          ? Promise.reject(new CoreError("internal", "git failed"))
          : Promise.resolve(repoInfo()),
    });
    const { onCreate } = renderWizard({ api });
    await settle();
    await fillRoom();
    await addAgent("impl", { worktree: false });
    fireEvent.change(screen.getByLabelText("Base branch"), { target: { value: "develop" } });
    fail = true;
    fireEvent.click(screen.getByRole("button", { name: "Check" }));
    await settle();
    await start();
    expect(lastSpec(onCreate).baseBranch).toBeNull();
  });
});

describe("the base branch of one repository", () => {
  /** Two repositories, `/a` and `/b`, each with the branch `develop`. */
  async function selectInA() {
    const api = makeApi({
      inspectRepo: (path) => Promise.resolve(repoInfo({ path, toplevel: path })),
    });
    const view = renderWizard({ api });
    await settle();
    await fillRoom("/a");
    await addAgent("impl");
    fireEvent.change(screen.getByLabelText("Base branch"), { target: { value: "develop" } });
    return view;
  }

  test("it does not go to another repository or to a template of it", async () => {
    const { api, onCreate } = await selectInA();
    await leavePath("/b");
    expect((screen.getByLabelText("Base branch") as HTMLSelectElement).value).toBe("");
    expect(
      screen.getByText('The base branch "develop" is not used: it belongs to another repository.'),
    ).toBeTruthy();
    // A template of `/b` does not get it.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
    await settle(() =>
      fireEvent.click(within(dialog("Save as template")).getByRole("button", { name: "Save" })),
    );
    expect(api.saveTemplate.mock.calls[0]?.[1]).toMatchObject({ repoPath: "/b", baseBranch: null });
    await start();
    expect(lastSpec(onCreate)).toMatchObject({ repoPath: "/b", baseBranch: null });
  });

  test("it comes back when the path goes back to its repository", async () => {
    const { onCreate } = await selectInA();
    await leavePath("/b");
    await leavePath("/a");
    await start();
    expect(lastSpec(onCreate)).toMatchObject({ repoPath: "/a", baseBranch: "develop" });
  });

  test("it does not go to another repository when the path changes during a check", async () => {
    const { onCreate } = await selectInA();
    fireEvent.click(screen.getByRole("button", { name: "Check" }));
    typePath("/b");
    await start();
    expect(lastSpec(onCreate)).toMatchObject({ repoPath: "/b", baseBranch: null });
  });
});

describe("templates", () => {
  test("Import template… fills the form from the file, names the file, and Start sends it", async () => {
    const file: TemplateFile = {
      fileName: "team.toml",
      templateName: "Docs team",
      room: {
        name: "docs-pass",
        brief: "Fix the README.",
        repoPath: "/repo",
        agents: [{ name: "writer", role: "Technical writer" }],
      },
      repoPathOutside: false,
    };
    const api = makeApi({ importTemplateFile: () => Promise.resolve(file) });
    const { onCreate } = renderWizard({ api });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Import template…" })));
    expect(api.importTemplateFile).toHaveBeenCalledTimes(1);
    // Section 7.1: no check of the path of a file before an action of the user.
    expect(api.inspectRepo).not.toHaveBeenCalled();
    expect(text("Room name").value).toBe("docs-pass");
    expect(row("writer")).toBeTruthy();
    expect(screen.getByText(/The form has the values of the file/).textContent).toMatch(
      /The form has the values of the file "team.toml" \(template "Docs team"\)/,
    );
    await start();
    expect(api.inspectRepo).toHaveBeenCalledWith("/repo");
    const spec = lastSpec(onCreate);
    expect(spec.name).toBe("docs-pass");
    expect(spec.agents).toHaveLength(1);
    expect(spec.agents[0]).toMatchObject({
      name: "writer",
      role: "Technical writer",
      provider: "a",
      permissionPreset: BUILT_IN_DEFAULTS.permissionPreset,
      compactThreshold: BUILT_IN_DEFAULTS.compactThreshold,
    });
    expect(spec.moderator).toEqual(START_MODERATOR);
    expect(spec.fullAuto).toBe(false);
  });

  test("a path outside the folder of the file is named, isolated, and checked only on Check", async () => {
    const file: TemplateFile = {
      fileName: "team.toml",
      templateName: "\u202eDocs",
      room: { repoPath: "/elsewhere/repo", agents: [{ name: "writer" }] },
      repoPathOutside: true,
    };
    const api = makeApi({ importTemplateFile: () => Promise.resolve(file) });
    renderWizard({ api });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Import template…" })));
    const note = screen.getByText(/is outside the folder of the file/);
    expect(note.textContent).toContain("The repository path /elsewhere/repo is outside");
    const isolated = [...note.querySelectorAll("bdi")].map((part) => part.textContent);
    expect(isolated).toEqual(["team.toml", "\u202eDocs", "/elsewhere/repo"]);
    expect(api.inspectRepo).not.toHaveBeenCalled();
    expect(screen.queryByText(/Repository trust/)).toBeNull();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Check" })));
    expect(api.inspectRepo).toHaveBeenCalledWith("/elsewhere/repo");
  });

  test("a moderator with only a provider in the file gets the start values of that provider", async () => {
    const suggestB = provider("b", {
      displayName: "Beta CLI",
      moderatorDefault: { model: "fast", effort: "medium" },
    });
    const file: TemplateFile = {
      fileName: "team.toml",
      templateName: null,
      room: { agents: [{ name: "writer" }], moderator: { settings: { provider: "b" } } },
      repoPathOutside: false,
    };
    const api = makeApi({ importTemplateFile: () => Promise.resolve(file) });
    renderWizard({ api, providers: [READY_A, suggestB] });
    await settle();
    expect(moderatorRow().textContent).toContain("Alpha CLI");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Import template…" })));
    expect(moderatorRow().textContent).toContain("Beta CLI · fast · Medium");
    // The dialog keeps the provider of the file.
    await settle(() =>
      fireEvent.click(within(moderatorRow()).getByRole("button", { name: "Edit moderator" })),
    );
    const box = dialog("Edit moderator");
    expect(within(box).getByLabelText<HTMLSelectElement>("Provider").value).toBe("b");
    expect(within(box).getByLabelText<HTMLSelectElement>("Model").value).toBe("fast");
  });

  test("the model and the effort of a role default are checked against the model list, as in the agent form", async () => {
    const defaults: AgentDefaults = {
      ...BUILT_IN_DEFAULTS,
      roles: { reviewer: { provider: "a", model: "gone", effort: "high" } },
    };
    const file: TemplateFile = {
      fileName: "team.toml",
      templateName: null,
      room: {
        name: "review-pass",
        brief: "Review the change.",
        repoPath: "/repo",
        agents: [
          { name: "rev", role: "reviewer" },
          { name: "own", role: "reviewer", provider: "a", model: "fast" },
        ],
      },
      repoPathOutside: false,
    };
    const api = makeApi({ importTemplateFile: () => Promise.resolve(file) });
    const { onCreate } = renderWizard({ api, defaults });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Import template…" })));
    expect(api.listModels).toHaveBeenCalledWith("a", false);
    const note = screen.getByText(/The form has the values of the file/);
    expect(note.textContent).toContain(
      'Agent "rev": The default model of this role is no longer offered. The form uses the default model of the CLI.',
    );
    expect(note.textContent).not.toContain('Agent "own"');
    expect([...note.querySelectorAll("bdi")].map((part) => part.textContent)).toContain("rev");
    expect(api.inspectRepo).not.toHaveBeenCalled();
    await start();
    const [rev, own] = lastSpec(onCreate).agents;
    // "gone" is not in the list: the default model of the CLI, whose levels have "high".
    expect(rev).toMatchObject({ model: null, effort: "high" });
    // "fast" of the file stays; "high" is not a level of "fast", so it goes.
    expect(own).toMatchObject({ model: "fast", effort: null });
  });

  describe("a model list that comes late", () => {
    const defaults: AgentDefaults = {
      ...BUILT_IN_DEFAULTS,
      roles: { reviewer: { provider: "a", model: "gone", effort: null } },
    };
    const reviewFile: TemplateFile = {
      fileName: "review.toml",
      templateName: null,
      room: {
        name: "review-pass",
        brief: "Review the change.",
        repoPath: "/repo",
        agents: [{ name: "rev", role: "reviewer", provider: "a" }],
      },
      repoPathOutside: false,
    };
    /** `listModels` that holds each answer while `hold` is true. */
    function heldLists() {
      const held: ((list: ModelOption[]) => void)[] = [];
      const state = { hold: false };
      const listModels: WizardApi["listModels"] = () => {
        if (!state.hold) return Promise.resolve({ models: MODELS, fromFallback: false });
        const answer = deferred<{ models: ModelOption[]; fromFallback: boolean }>();
        held.push((models) => answer.resolve({ models, fromFallback: false }));
        return answer.promise;
      };
      const release = () => {
        for (const resolve of held.splice(0)) resolve(MODELS);
      };
      return { state, listModels, release };
    }
    const GONE_NOTE = 'Agent "rev"';

    test("after an edit of the user, the agent keeps the edit and the note does not name it", async () => {
      const lists = heldLists();
      const api = makeApi({
        importTemplateFile: () => Promise.resolve(reviewFile),
        listModels: lists.listModels,
      });
      const { onCreate } = renderWizard({ api, defaults });
      await settle();
      lists.state.hold = true;
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Import template…" })));
      lists.state.hold = false;
      await settle(() =>
        fireEvent.click(within(row("rev")).getByRole("button", { name: "Edit rev" })),
      );
      const box = dialog("Edit rev");
      fireEvent.change(within(box).getByLabelText("Model"), { target: { value: "fast" } });
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
      await settle(() => lists.release());
      expect(row("rev").textContent).toContain("fast");
      expect(screen.getByText(/The form has the values of the file/).textContent).not.toContain(
        GONE_NOTE,
      );
      await start();
      expect(lastSpec(onCreate).agents[0]).toMatchObject({ name: "rev", model: "fast" });
    });

    test("after a newer import, the answer of the old import changes nothing", async () => {
      const lists = heldLists();
      const files = [reviewFile, { ...reviewFile, fileName: "second.toml" }];
      const api = makeApi({
        importTemplateFile: () => Promise.resolve(files.shift() ?? null),
        listModels: lists.listModels,
      });
      const { onCreate } = renderWizard({ api, defaults });
      await settle();
      lists.state.hold = true;
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Import template…" })));
      // The second import waits for its list too; only its answer counts.
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Import template…" })));
      await settle(() => lists.release());
      const note = screen.getByText(/The form has the values of the file/).textContent ?? "";
      expect(note).toContain('"second.toml"');
      expect(note.split(GONE_NOTE)).toHaveLength(2);
      await start();
      expect(lastSpec(onCreate).agents[0]).toMatchObject({ name: "rev", model: null });
    });
  });

  test("a cancelled import changes nothing, and a failed import shows the error", async () => {
    const api = makeApi({
      importTemplateFile: vi
        .fn<WizardApi["importTemplateFile"]>()
        .mockResolvedValueOnce(null)
        .mockRejectedValueOnce({ kind: "invalid", message: 'line 3, unknown field "colour"' }),
    });
    renderWizard({ api });
    await settle();
    fireEvent.change(text("Room name"), { target: { value: "kept" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Import template…" })));
    expect(text("Room name").value).toBe("kept");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Import template…" })));
    expect(screen.getByRole("alert").textContent).toContain('line 3, unknown field "colour"');
    expect(text("Room name").value).toBe("kept");
  });

  test("Export template… writes the template through the core and shows the path", async () => {
    const api = makeApi({
      exportTemplateFile: () => Promise.resolve({ path: "/work/team.toml", bytes: 120 }),
    });
    renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Export template…" })));
    expect(api.exportTemplateFile).toHaveBeenCalledWith("t1");
    expect(screen.getByText(/The template was exported to/).textContent).toContain(
      "/work/team.toml",
    );
  });

  test("Use fills the form and the moderator from the template, and Start sends its spec", async () => {
    const { api, onCreate } = renderWizard({ templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    expect(api.getTemplate).toHaveBeenCalledWith("t1");
    expect(api.inspectRepo).toHaveBeenCalledWith("/repo");
    expect(text("Room name").value).toBe("Parser");
    expect((screen.getByLabelText("Base branch") as HTMLSelectElement).value).toBe("develop");
    expect(row("lead")).toBeTruthy();
    expect(row("impl")).toBeTruthy();
    expect(moderatorRow().textContent).toContain("chair");
    expect(moderatorRow().textContent).toContain("Beta CLI · fast · Medium");
    expect(screen.getByText(/the values of the template "Review pair"/)).toBeTruthy();
    const warning = screen.getByRole("complementary", { name: "Full auto warning" });
    expect(warning.textContent).toContain("Each agent runs on Full auto.");
    await start();
    // The template has no policy and no threshold: the defaults fill them.
    expect(lastSpec(onCreate)).toEqual({
      ...TEMPLATE_SPEC,
      agents: TEMPLATE_SPEC.agents.map((agent) => ({
        ...agent,
        contextPolicy: BUILT_IN_DEFAULTS.workerPolicy,
        compactThreshold: BUILT_IN_DEFAULTS.compactThreshold,
      })),
    });
    expectAcceptedSpec(lastSpec(onCreate), ["a", "b"]);
  });

  test("a template of an earlier version with no moderator gets the start values", async () => {
    const api = makeApi({
      getTemplate: () =>
        Promise.resolve({
          ...TEMPLATE,
          spec: {
            ...TEMPLATE_SPEC,
            agents: [
              { ...(TEMPLATE_SPEC.agents[0] as NewRoom["agents"][0]), name: "moderator" },
              TEMPLATE_SPEC.agents[1] as NewRoom["agents"][0],
            ],
            moderator: null,
          },
        }),
    });
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    // An agent of the template has the name "moderator": the first free name.
    expect(moderatorRow().textContent).toContain("moderator-2");
    expect(moderatorRow().textContent).toContain("Alpha CLI · Provider default · Low");
    await start();
    expect(lastSpec(onCreate).moderator).toEqual({ ...START_MODERATOR, name: "moderator-2" });
  });

  test("a template with a worktree and a folder that is not a repository turns the worktree off", async () => {
    const api = makeApi({ inspectRepo: () => Promise.resolve(NOT_GIT) });
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    await start();
    expect(lastSpec(onCreate).agents.map((agent) => agent.worktree)).toEqual([false, false]);
    expect(lastSpec(onCreate).baseBranch).toBeNull();
  });

  describe("with a missing folder", () => {
    const MISSING = { ...NOT_GIT, missing: true, error: "cannot change to '/repo'" };

    /**
     * The folder `/repo` of the template is gone, and `/moved` is the
     * repository. `/other` is another repository, and `/plain` has none.
     */
    async function renderTemplate(moved: Partial<RepoInfo> = {}) {
      const api = makeApi({
        inspectRepo: (path) =>
          Promise.resolve(
            path === "/moved"
              ? repoInfo({ path, toplevel: path, ...moved })
              : path === "/other"
                ? repoInfo({ path, toplevel: path })
                : path === "/plain"
                  ? { ...NOT_GIT, path }
                  : MISSING,
          ),
      });
      const view = renderWizard({ api, templates: [SUMMARY] });
      await settle();
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
      return view;
    }

    async function correctPath(): Promise<void> {
      // Each key press changes the path before the check at the blur.
      typePath("/");
      typePath("/mov");
      await leavePath("/moved");
    }

    function worktrees(spec: NewRoom | undefined): boolean[] | undefined {
      return spec?.agents.map((agent) => agent.worktree);
    }

    async function saveAsTemplate(api: ReturnType<typeof makeApi>): Promise<NewRoom | undefined> {
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
      const box = dialog("Save as template");
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Save" })));
      return api.saveTemplate.mock.calls.at(-1)?.[1];
    }

    test("Use fills the form, says that the folder is missing, and Start refuses it", async () => {
      const { api, onCreate } = await renderTemplate();
      expect(text("Repository path").value).toBe("/repo");
      expect(screen.getByText(MISSING_FOLDER_TEXT)).toBeTruthy();
      expect(screen.queryByText(/^This folder is not a git repository/)).toBeNull();
      expect(api.getRepoTrust).not.toHaveBeenCalled();
      expect(row("lead")).toBeTruthy();
      expect(row("impl").textContent).toContain("Own worktree");
      await start();
      expect(onCreate).not.toHaveBeenCalled();
      expect(errorItems()).toEqual([`Repository path: ${MISSING_FOLDER_ERROR}`]);
    });

    test("the correct path keeps the agents, the worktrees, the base branch and the settings", async () => {
      const { onCreate } = await renderTemplate();
      // An agent with a worktree can change before the path is correct.
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
      fireEvent.change(text("Prompt", dialog("Edit impl")), { target: { value: "Write tests." } });
      await settle(() =>
        fireEvent.click(within(dialog("Edit impl")).getByRole("button", { name: "Done" })),
      );
      expect(screen.queryByRole("dialog")).toBeNull();
      await correctPath();
      expect(screen.queryByText(MISSING_FOLDER_TEXT)).toBeNull();
      await start();
      const spec = lastSpec(onCreate);
      expect(spec).toMatchObject({
        name: TEMPLATE_SPEC.name,
        brief: TEMPLATE_SPEC.brief,
        repoPath: "/moved",
        baseBranch: "develop",
        settings: TEMPLATE_SPEC.settings,
        moderator: CHAIR,
      });
      expect(spec.agents.map((agent) => [agent.name, agent.prompt, agent.worktree])).toEqual([
        ["lead", "Lead the work.", false],
        ["impl", "Write tests.", true],
      ]);
    });

    test("a base branch that the new repository does not have goes", async () => {
      const { onCreate } = await renderTemplate({ branches: ["main"] });
      await correctPath();
      await start();
      expect(lastSpec(onCreate).baseBranch).toBeNull();
    });

    test("Start checks the folder again: the user can make it again", async () => {
      const { api, onCreate } = await renderTemplate();
      api.inspectRepo.mockImplementation(() => Promise.resolve(repoInfo()));
      await start();
      expect(lastSpec(onCreate)).toMatchObject({ repoPath: "/repo", baseBranch: "develop" });
    });

    test("Save as template keeps the path, the base branch and the worktrees", async () => {
      const { api } = await renderTemplate();
      const saved = await saveAsTemplate(api);
      expect(saved).toMatchObject({ repoPath: "/repo", baseBranch: "develop" });
      expect(worktrees(saved)).toEqual([false, true]);
    });

    test("a folder with no repository on the way does not remove the values", async () => {
      const { api, onCreate } = await renderTemplate();
      await leavePath("/plain");
      expect(row("impl").textContent).toContain(NO_WORKTREE_TEXT);
      expect(row("lead").textContent).not.toContain(NO_WORKTREE_TEXT);
      expect(
        screen.getByText(
          'The base branch "develop" is not used: this folder is not a git repository.',
        ),
      ).toBeTruthy();
      // An edit of another field keeps the wanted worktree.
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
      const box = dialog("Edit impl");
      const toggle = within(box).getByRole<HTMLInputElement>("checkbox", {
        name: "Own git worktree",
      });
      expect([toggle.checked, toggle.disabled]).toEqual([false, true]);
      fireEvent.change(text("Prompt", box), { target: { value: "Write tests." } });
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
      // A template gets the wanted values.
      const saved = await saveAsTemplate(api);
      expect(saved).toMatchObject({ repoPath: "/plain", baseBranch: "develop" });
      expect(worktrees(saved)).toEqual([false, true]);

      await correctPath();
      expect(row("impl").textContent).toContain("Own worktree");
      await start();
      expect(lastSpec(onCreate)).toMatchObject({ repoPath: "/moved", baseBranch: "develop" });
      expect(worktrees(lastSpec(onCreate))).toEqual([false, true]);
    });

    test("another repository on the way does not take the base branch of the template", async () => {
      const { onCreate } = await renderTemplate();
      await leavePath("/other");
      await correctPath();
      await start();
      expect(lastSpec(onCreate)).toMatchObject({ repoPath: "/moved", baseBranch: "develop" });
    });

    test("a late answer for the old path does not change the values", async () => {
      const late = deferred<RepoInfo>();
      const { api, onCreate } = await renderTemplate();
      const answer = api.inspectRepo.getMockImplementation() as WizardApi["inspectRepo"];
      api.inspectRepo.mockImplementation((path) =>
        path === "/plain" ? late.promise : answer(path),
      );
      await leavePath("/plain");
      typePath("/moved");
      await settle(() => late.resolve(NOT_GIT));
      await start();
      expect(lastSpec(onCreate)).toMatchObject({ repoPath: "/moved", baseBranch: "develop" });
      expect(worktrees(lastSpec(onCreate))).toEqual([false, true]);
    });

    test("Start holds when its check takes the worktrees away, and the next Start sends", async () => {
      const { api, onCreate } = await renderTemplate();
      // The user makes the folder again, with no repository in it.
      api.inspectRepo.mockImplementation(() => Promise.resolve(NOT_GIT));
      await start();
      expect(onCreate).not.toHaveBeenCalled();
      expect(screen.getByText(START_HELD_TEXT)).toBeTruthy();
      expect(row("impl").textContent).toContain(NO_WORKTREE_TEXT);
      await start();
      expect(onCreate).toHaveBeenCalledTimes(1);
      expect(worktrees(lastSpec(onCreate))).toEqual([false, false]);
      expect(lastSpec(onCreate).baseBranch).toBeNull();
    });

    test("Start holds when the check ends between the press and the click", async () => {
      const { onCreate } = await renderTemplate();
      typePath("/plain");
      fireEvent.pointerDown(screen.getByRole("button", { name: "Start" }));
      await settle(() => fireEvent.blur(text("Repository path")));
      await start();
      expect(onCreate).not.toHaveBeenCalled();
      expect(screen.getByText(START_HELD_TEXT)).toBeTruthy();
      await start();
      expect(onCreate).toHaveBeenCalledTimes(1);
    });

    test("after a refused Start, a key press in the path gives no advice about the worktree", async () => {
      await renderTemplate();
      await start();
      typePath("/mov");
      expect(screen.queryByText(/turn off the worktree/)).toBeNull();
      expect(screen.queryByText("Has errors")).toBeNull();
    });
  });

  test("with a failed check, Start asks about the worktree, and a template keeps it", async () => {
    const api = makeApi({
      inspectRepo: () => Promise.reject(new CoreError("internal", "git did not answer")),
    });
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    expect(errorItems()).toEqual(["Agent 2: Check the repository path, or turn off the worktree."]);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
    await settle(() =>
      fireEvent.click(within(dialog("Save as template")).getByRole("button", { name: "Save" })),
    );
    const saved = api.saveTemplate.mock.calls[0]?.[1];
    expect(saved?.baseBranch).toBe("develop");
    expect(saved?.agents.map((agent) => agent.worktree)).toEqual([false, true]);
  });

  test("the base branch of a template whose repository exists does not go to another one", async () => {
    const api = makeApi({
      inspectRepo: (path) => Promise.resolve(repoInfo({ path, toplevel: path })),
    });
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    await leavePath("/b");
    await start();
    expect(lastSpec(onCreate)).toMatchObject({ repoPath: "/b", baseBranch: null });
  });

  test("Start right after Use waits for the check, and sends the top-level folder", async () => {
    const check = deferred<RepoInfo>();
    const api = makeApi({ inspectRepo: () => check.promise });
    api.getTemplate.mockImplementation(() =>
      Promise.resolve({ ...TEMPLATE, spec: { ...TEMPLATE_SPEC, repoPath: "/repo/sub" } }),
    );
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Starting…" })).toBeTruthy();
    await settle(() =>
      check.resolve(repoInfo({ path: "/repo/sub", toplevel: "/repo", branches: ["main"] })),
    );
    // The repository does not have the base branch: the form shows it first.
    expect(onCreate).not.toHaveBeenCalled();
    expect(screen.getByText(START_HELD_TEXT)).toBeTruthy();
    expect(
      screen.getByText('The base branch "develop" is not used: this repository does not have it.'),
    ).toBeTruthy();
    await start();
    expect(onCreate).toHaveBeenCalledTimes(1);
    expect(lastSpec(onCreate).repoPath).toBe("/repo");
    expect(lastSpec(onCreate).baseBranch).toBeNull();
  });

  test("a getTemplate failure shows its message at the template", async () => {
    const api = makeApi({
      getTemplate: () => Promise.reject(new CoreError("not_found", "no template t1")),
    });
    renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    expect(screen.getByRole("alert").textContent).toBe(
      "The template could not be read: no template t1",
    );
  });

  test("Save as template keeps the moderator", async () => {
    const { api } = renderWizard();
    await settle();
    await fillRoom();
    await addAgent("impl");
    await settle(() =>
      fireEvent.click(within(moderatorRow()).getByRole("button", { name: "Edit moderator" })),
    );
    fireEvent.change(text("Name", dialog("Edit moderator")), { target: { value: "chair" } });
    await settle(() =>
      fireEvent.click(within(dialog("Edit moderator")).getByRole("button", { name: "Done" })),
    );
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
    const box = dialog("Save as template");
    expect(text("Template name", box).value).toBe("Parser");
    fireEvent.change(text("Template name", box), { target: { value: "Pair" } });
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Save" })));
    expect(api.saveTemplate).toHaveBeenCalledTimes(1);
    const [savedName, spec, replace] = api.saveTemplate.mock.calls[0] ?? [];
    expect(savedName).toBe("Pair");
    expect(replace).toBe(false);
    const saved = spec as NewRoom;
    expect(saved.moderator?.name).toBe("chair");
    expect(saved.moderator?.settings).toMatchObject({ provider: "a", effort: "low", model: null });
    expect(saved.agents.map((agent) => agent.name)).toEqual(["impl"]);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByText("Pair")).toBeTruthy();
  });

  test("Save as template refuses what save_template refuses: the prompt limit", async () => {
    const { api } = renderWizard();
    await settle();
    await fillRoom();
    // Three prompts under the core limit of one prompt, together over 64 KiB.
    await addAgent("one", { prompt: "y".repeat(30_000) });
    await addAgent("two", { prompt: "y".repeat(30_000) });
    await addAgent("three", { prompt: "y".repeat(6_000) });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(errorItems()[0]).toMatch(/^The prompts of the room have .* KB\. The limit is 64 KB\.$/);
    expect(api.saveTemplate).not.toHaveBeenCalled();
  });

  test("a template name that exists asks to replace it", async () => {
    const api = makeApi({
      saveTemplate: (name, spec) =>
        Promise.resolve({ id: "t1", name, agentCount: spec.agents.length, brief: spec.brief }),
    });
    renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await fillRoom();
    await addAgent("impl");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
    const box = dialog("Save as template");
    fireEvent.change(text("Template name", box), { target: { value: "review PAIR" } });
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Save" })));
    expect(api.saveTemplate).not.toHaveBeenCalled();
    const confirm = screen.getByRole("group", { name: "Replace the template" });
    await settle(() => fireEvent.click(within(confirm).getByRole("button", { name: "Replace" })));
    expect(api.saveTemplate.mock.calls[0]?.[2]).toBe(true);
    expect(screen.getAllByRole("button", { name: "Use" })).toHaveLength(1);
  });

  test("a saveTemplate failure keeps the dialog and shows the message", async () => {
    const api = makeApi({
      saveTemplate: () => Promise.reject(new CoreError("invalid", "the template needs a name")),
    });
    renderWizard({ api });
    await settle();
    await fillRoom();
    await addAgent("impl");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
    const box = dialog("Save as template");
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Save" })));
    expect(within(box).getByRole("alert").textContent).toBe(
      "The template was not saved: the template needs a name",
    );
  });

  test("Escape closes the Save as template dialog, and the focus goes back", async () => {
    const { api } = renderWizard();
    await settle();
    await fillRoom();
    await addAgent("impl");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
    fireEvent.keyDown(text("Template name", dialog("Save as template")), { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Save as template" }));
    expect(api.saveTemplate).not.toHaveBeenCalled();
  });

  test("Delete asks, then deletes the template", async () => {
    const { api } = renderWizard({ templates: [SUMMARY] });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    const confirm = screen.getByRole("group", { name: "Delete the template Review pair" });
    await settle(() =>
      fireEvent.click(within(confirm).getByRole("button", { name: "Delete the template" })),
    );
    expect(api.deleteTemplate).toHaveBeenCalledWith("t1");
    expect(screen.queryByText("Review pair")).toBeNull();
  });

  test("the Templates button opens the wizard on its template list", async () => {
    renderWizard({ templates: [SUMMARY], initialView: "templates" });
    await settle();
    expect(document.activeElement).toBe(
      screen.getByRole("heading", { name: "Start from a template" }),
    );
  });
});

describe("the defaults for new agents and rooms", () => {
  const ASK: AgentDefaults = {
    permissionPreset: "ask",
    workerPolicy: "manual",
    moderatorPolicy: "compact",
    compactThreshold: 60,
    worktree: false,
    roles: {},
  };

  test("each new agent and the moderator take the defaults", async () => {
    const { onCreate } = renderWizard({ defaults: ASK });
    await settle();
    await fillRoom();
    await addAgent("impl");
    await start();
    const spec = lastSpec(onCreate);
    expect(
      spec.agents.map((agent) => [
        agent.permissionPreset,
        agent.contextPolicy,
        agent.compactThreshold,
        agent.worktree,
      ]),
    ).toEqual([["ask", "manual", 60, false]]);
    expect(spec.moderator?.settings).toMatchObject({
      contextPolicy: "compact",
      compactThreshold: 60,
    });
    expect(screen.queryByRole("complementary", { name: "Full auto warning" })).toBeNull();
  });

  test("defaults that arrive late fill each agent field that the user did not set", async () => {
    const api = makeApi();
    const onCreate = vi.fn(() => Promise.resolve());
    const props = {
      providers: [READY_A, READY_B],
      templates: [],
      api,
      onCreate,
      onCancel: () => {},
    };
    const { rerender } = render(<Wizard {...props} />);
    await settle();
    expect(screen.getByText(/has not read the saved defaults/)).toBeTruthy();
    await addAgent("lead");
    await addAgent("impl", { preset: "full_auto" });
    rerender(<Wizard {...props} defaults={ASK} />);
    await settle();
    expect(screen.queryByText(/has not read the saved defaults/)).toBeNull();
    // The first read of the defaults is no change from another screen.
    expect(screen.queryByText(CHANGED_ELSEWHERE)).toBeNull();
    await fillRoom();
    await start();
    expect(
      lastSpec(onCreate).agents.map((agent) => [
        agent.permissionPreset,
        agent.contextPolicy,
        agent.compactThreshold,
      ]),
    ).toEqual([
      ["ask", "manual", 60],
      ["full_auto", "manual", 60],
    ]);
  });

  function wizardProps(change: { templates?: TemplateSummary[] } = {}) {
    return {
      providers: [READY_A, READY_B],
      templates: change.templates ?? [],
      api: makeApi(),
      onCreate: vi.fn((_spec: NewRoom) => Promise.resolve()),
      onCancel: () => {},
    };
  }

  test("phone issue 1.3: a new default preset shows the line; an untouched agent follows it, a chosen preset stays, OK changes nothing", async () => {
    const props = wizardProps();
    const { rerender } = render(<Wizard {...props} defaults={ASK} />);
    await settle();
    await addAgent("lead");
    await addAgent("impl", { preset: "edit_worktree" });
    expect(screen.queryByText(CHANGED_ELSEWHERE)).toBeNull();
    const fullAuto = { ...ASK, permissionPreset: "full_auto" as const };
    rerender(<Wizard {...props} defaults={fullAuto} />);
    await settle();
    expect(screen.getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    expect(screen.queryByRole("button", { name: USE_NEW_VALUES })).toBeNull();
    // The untouched agent follows the default: the badge and the warning show.
    expect(within(row("lead")).getByTitle(FULL_AUTO_WARNING)).toBeTruthy();
    expect(within(row("impl")).queryByTitle(FULL_AUTO_WARNING)).toBeNull();
    const warning = screen.getByRole("complementary", { name: "Full auto warning" });
    expect(warning.textContent).toContain(FULL_AUTO_WARNING);
    // OK only closes the line.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: CLOSE_LINE })));
    expect(screen.queryByText(CHANGED_ELSEWHERE)).toBeNull();
    expect(within(row("impl")).queryByTitle(FULL_AUTO_WARNING)).toBeNull();
    // A second change after OK: the chosen preset still stays, the line comes again.
    rerender(<Wizard {...props} defaults={{ ...fullAuto, permissionPreset: "ask" }} />);
    await settle();
    expect(screen.getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    rerender(<Wizard {...props} defaults={fullAuto} />);
    await settle();
    await fillRoom();
    await start();
    expect(lastSpec(props.onCreate).agents.map((agent) => agent.permissionPreset)).toEqual([
      "full_auto",
      "edit_worktree",
    ]);
  });

  test("phone issue 1.3: the agents of a template keep their values at a new default preset and after OK", async () => {
    const props = wizardProps({ templates: [SUMMARY] });
    const { rerender } = render(<Wizard {...props} defaults={ASK} />);
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    rerender(<Wizard {...props} defaults={{ ...ASK, permissionPreset: "edit_worktree" }} />);
    await settle();
    expect(screen.getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: CLOSE_LINE })));
    rerender(<Wizard {...props} defaults={{ ...ASK, permissionPreset: "ask" }} />);
    await settle();
    await start();
    expect(lastSpec(props.onCreate).agents.map((agent) => agent.permissionPreset)).toEqual(
      TEMPLATE_SPEC.agents.map((agent) => agent.permissionPreset),
    );
  });

  // Review of PR #583, P2-B (probes W1 to W3): the agent dialog compares
  // with its value at the open, not with the agent of the list.
  describe("the agent dialog while the default preset changes", () => {
    const presetIn = (box: HTMLElement) =>
      (within(box).getByLabelText("Permission preset") as HTMLSelectElement).value;
    const sentPresets = (props: ReturnType<typeof wizardProps>) =>
      lastSpec(props.onCreate).agents.map((agent) => agent.permissionPreset);
    const withPreset = (preset: AgentDefaults["permissionPreset"]) => ({
      ...ASK,
      permissionPreset: preset,
    });
    async function editRow(name: string): Promise<HTMLElement> {
      await settle(() =>
        fireEvent.click(within(row(name)).getByRole("button", { name: `Edit ${name}` })),
      );
      return dialog(`Edit ${name}`);
    }

    test("W1 Edit: Done with no change keeps an untouched agent on the defaults", async () => {
      const props = wizardProps();
      const { rerender } = render(<Wizard {...props} defaults={ASK} />);
      await settle();
      await addAgent("lead");
      const box = await editRow("lead");
      rerender(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      // The dialog shows its value at the open.
      expect(presetIn(box)).toBe("ask");
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
      // After Done the untouched preset has the current default.
      expect(within(row("lead")).getByTitle(FULL_AUTO_WARNING)).toBeTruthy();
      rerender(<Wizard {...props} defaults={withPreset("edit_worktree")} />);
      await settle();
      await fillRoom();
      await start();
      expect(sentPresets(props)).toEqual(["edit_worktree"]);
    });

    test("W3 Add: an agent that the user did not set follows the defaults", async () => {
      const props = wizardProps();
      const { rerender } = render(<Wizard {...props} defaults={ASK} />);
      await settle();
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
      rerender(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      const box = dialog("Add agent");
      fireEvent.change(text("Name", box), { target: { value: "lead" } });
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Add agent" })));
      expect(within(row("lead")).getByTitle(FULL_AUTO_WARNING)).toBeTruthy();
      rerender(<Wizard {...props} defaults={withPreset("edit_worktree")} />);
      await settle();
      await fillRoom();
      await start();
      expect(sentPresets(props)).toEqual(["edit_worktree"]);
    });

    test("W2 Edit: a preset that the user set in the dialog stays after a later default change", async () => {
      const props = wizardProps();
      const { rerender } = render(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      await addAgent("lead");
      const box = await editRow("lead");
      rerender(<Wizard {...props} defaults={ASK} />);
      await settle();
      fireEvent.change(within(box).getByLabelText("Permission preset"), {
        target: { value: "ask" },
      });
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
      rerender(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      expect(within(row("lead")).queryByTitle(FULL_AUTO_WARNING)).toBeNull();
      await fillRoom();
      await start();
      expect(sentPresets(props)).toEqual(["ask"]);
    });

    test("W2 Add: a preset that the user set in the dialog stays after a later default change", async () => {
      const props = wizardProps();
      const { rerender } = render(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
      rerender(<Wizard {...props} defaults={ASK} />);
      await settle();
      const box = dialog("Add agent");
      fireEvent.change(text("Name", box), { target: { value: "lead" } });
      fireEvent.change(within(box).getByLabelText("Permission preset"), {
        target: { value: "ask" },
      });
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Add agent" })));
      rerender(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      await fillRoom();
      await start();
      expect(sentPresets(props)).toEqual(["ask"]);
    });

    test("Edit: Done with no change keeps a chosen preset chosen", async () => {
      const props = wizardProps();
      const { rerender } = render(<Wizard {...props} defaults={ASK} />);
      await settle();
      await addAgent("lead", { preset: "edit_worktree" });
      const box = await editRow("lead");
      rerender(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
      rerender(<Wizard {...props} defaults={withPreset("ask")} />);
      await settle();
      await fillRoom();
      await start();
      expect(sentPresets(props)).toEqual(["edit_worktree"]);
    });

    // #593 (review of PR #583, P3-E, probe T1): a field that the user
    // changed in the dialog is chosen, also when the user changed it back
    // to the value at the open.
    const selectPreset = (box: HTMLElement, preset: AgentDefaults["permissionPreset"]) =>
      fireEvent.change(within(box).getByLabelText("Permission preset"), {
        target: { value: preset },
      });

    test("#593 Edit: a preset changed and changed back to its value at the open stays", async () => {
      const props = wizardProps();
      const { rerender } = render(<Wizard {...props} defaults={ASK} />);
      await settle();
      await addAgent("lead");
      const box = await editRow("lead");
      rerender(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      selectPreset(box, "edit_worktree");
      selectPreset(box, "ask");
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
      expect(within(row("lead")).queryByTitle(FULL_AUTO_WARNING)).toBeNull();
      expect(screen.queryByRole("complementary", { name: "Full auto warning" })).toBeNull();
      await fillRoom();
      await start();
      expect(sentPresets(props)).toEqual(["ask"]);
    });

    test("#593 Add: a preset changed and changed back to its value at the open stays", async () => {
      const props = wizardProps();
      const { rerender } = render(<Wizard {...props} defaults={ASK} />);
      await settle();
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
      rerender(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      const box = dialog("Add agent");
      fireEvent.change(text("Name", box), { target: { value: "lead" } });
      selectPreset(box, "edit_worktree");
      selectPreset(box, "ask");
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Add agent" })));
      expect(within(row("lead")).queryByTitle(FULL_AUTO_WARNING)).toBeNull();
      await fillRoom();
      await start();
      expect(sentPresets(props)).toEqual(["ask"]);
    });

    test("#593: a preset changed back with no change of the default is chosen; an untouched field follows", async () => {
      const props = wizardProps();
      const { rerender } = render(<Wizard {...props} defaults={ASK} />);
      await settle();
      await addAgent("lead");
      await addAgent("impl");
      const box = await editRow("lead");
      selectPreset(box, "full_auto");
      selectPreset(box, "ask");
      // Only the threshold of impl is untouched in this test: lead touches
      // the preset alone, so its threshold follows too.
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
      rerender(
        <Wizard {...props} defaults={{ ...withPreset("edit_worktree"), compactThreshold: 75 }} />,
      );
      await settle();
      await fillRoom();
      await start();
      expect(
        lastSpec(props.onCreate).agents.map((agent) => [
          agent.permissionPreset,
          agent.compactThreshold,
        ]),
      ).toEqual([
        ["ask", 75],
        ["edit_worktree", 75],
      ]);
    });

    test("#593: the dialog shows the line of a new default preset; OK changes nothing", async () => {
      const props = wizardProps();
      const { rerender } = render(<Wizard {...props} defaults={ASK} />);
      await settle();
      await addAgent("lead");
      const box = await editRow("lead");
      // The default at the open is no change.
      expect(within(box).queryByText(CHANGED_ELSEWHERE)).toBeNull();
      rerender(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      expect(within(box).getByText(CHANGED_ELSEWHERE)).toBeTruthy();
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: CLOSE_LINE })));
      expect(within(box).queryByText(CHANGED_ELSEWHERE)).toBeNull();
      // OK changes no field of the dialog and chooses nothing.
      expect(presetIn(box)).toBe("ask");
      await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Done" })));
      expect(within(row("lead")).getByTitle(FULL_AUTO_WARNING)).toBeTruthy();
      rerender(<Wizard {...props} defaults={withPreset("edit_worktree")} />);
      await settle();
      await fillRoom();
      await start();
      expect(sentPresets(props)).toEqual(["edit_worktree"]);
    });

    test("#593: the Add agent dialog shows the line too", async () => {
      const props = wizardProps();
      const { rerender } = render(<Wizard {...props} defaults={ASK} />);
      await settle();
      await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
      const box = dialog("Add agent");
      expect(within(box).queryByText(CHANGED_ELSEWHERE)).toBeNull();
      rerender(<Wizard {...props} defaults={withPreset("full_auto")} />);
      await settle();
      expect(within(box).getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    });
  });

  // #593: Enter in a field does not start a room while the Full auto warning
  // shows. The browser submits the form at an Enter that nobody stopped
  // (implicit submission); jsdom does not, so `pressEnter` does it.
  describe("Enter in a field", () => {
    function pressEnter(field: HTMLElement): void {
      if (fireEvent.keyDown(field, { key: "Enter" })) {
        fireEvent.submit(field.closest("form") as HTMLFormElement);
      }
    }

    test("with a Full auto agent, Enter moves the view and the focus to the warning; Start starts the room", async () => {
      const scrolled = vi.fn();
      const before = Element.prototype.scrollIntoView;
      Element.prototype.scrollIntoView = scrolled;
      try {
        const { onCreate } = renderWizard({ defaults: ASK });
        await settle();
        await fillRoom();
        await addAgent("impl", { preset: "full_auto" });
        await settle(() => pressEnter(text("Room name")));
        expect(onCreate).not.toHaveBeenCalled();
        const warning = screen.getByRole("complementary", { name: "Full auto warning" });
        expect(document.activeElement).toBe(warning);
        expect(scrolled).toHaveBeenCalledTimes(1);
        expect(scrolled.mock.contexts[0]).toBe(warning);
        await start();
        expect(lastSpec(onCreate).agents.map((agent) => agent.permissionPreset)).toEqual([
          "full_auto",
        ]);
      } finally {
        Element.prototype.scrollIntoView = before;
      }
    });

    test("with a Full auto agent, Enter on a button, in a text area and during IME input works as before", async () => {
      const { onCreate } = renderWizard({ defaults: ASK });
      await settle();
      await fillRoom();
      await addAgent("impl", { preset: "full_auto" });
      const warning = screen.getByRole("complementary", { name: "Full auto warning" });
      const brief = text("Brief");
      brief.focus();
      // A new line in the Brief: the handler does not stop the key.
      expect(fireEvent.keyDown(brief, { key: "Enter" })).toBe(true);
      expect(document.activeElement).toBe(brief);
      const name = text("Room name");
      name.focus();
      // The Enter that ends an IME composition is no submit.
      expect(fireEvent.keyDown(name, { key: "Enter", isComposing: true })).toBe(true);
      expect(document.activeElement).toBe(name);
      expect(document.activeElement).not.toBe(warning);
      expect(onCreate).not.toHaveBeenCalled();
      // Enter on the focused Start button clicks it: the room starts.
      const startButton = screen.getByRole("button", { name: "Start" });
      startButton.focus();
      expect(fireEvent.keyDown(startButton, { key: "Enter" })).toBe(true);
      await start();
      expect(onCreate).toHaveBeenCalledTimes(1);
    });

    test("the warning that takes the focus has its text as its description", async () => {
      renderWizard({ defaults: ASK });
      await settle();
      await addAgent("impl", { preset: "full_auto" });
      const warning = screen.getByRole("complementary", { name: "Full auto warning" });
      const ids = (warning.getAttribute("aria-describedby") ?? "").split(" ");
      const described = ids.map((part) => document.getElementById(part)?.textContent ?? "");
      expect(described).toHaveLength(2);
      expect(described[0]).toContain("Each agent runs on Full auto.");
      expect(described[1]).toBe(FULL_AUTO_WARNING);
    });

    test("with no Full auto agent, Enter starts the room as before", async () => {
      const { onCreate } = renderWizard({ defaults: ASK });
      await settle();
      await fillRoom();
      await addAgent("impl");
      await settle(() => pressEnter(text("Room name")));
      expect(lastSpec(onCreate).agents.map((agent) => agent.permissionPreset)).toEqual(["ask"]);
    });
  });

  const ROOM_DEFAULTS = {
    ...DEFAULT_ROOM_SETTINGS,
    depthCap: 7,
    concurrentTurns: 2,
    turnBudget: 90,
    moderatorTurnsPerHour: 40,
  };

  test("the room defaults fill the guardrails of the new room, with the M5 limits", async () => {
    const view = renderWizard({ roomDefaults: ROOM_DEFAULTS });
    await settle();
    expect(text("Depth cap").value).toBe("7");
    expect(text("Moderator turns in one hour").value).toBe("40");
    await fillRoom();
    await addAgent("impl");
    await start();
    expect(lastSpec(view.onCreate).settings).toEqual(ROOM_DEFAULTS);
  });

  test("issue #447: a room default with no limit and a box of the wizard send null", async () => {
    const defaults = { ...ROOM_DEFAULTS, turnsPerAgentPerHour: null };
    const view = renderWizard({ roomDefaults: defaults });
    await settle();
    expect(text("Turns for each agent in one hour").value).toBe("Unlimited");
    fireEvent.click(screen.getByRole("checkbox", { name: "Depth cap: no limit" }));
    expect(text("Depth cap").value).toBe("Unlimited");
    await fillRoom();
    await addAgent("impl");
    await start();
    expect(lastSpec(view.onCreate).settings).toEqual({ ...defaults, depthCap: null });
  });

  test("the guardrails of a template win over the room defaults", async () => {
    renderWizard({ roomDefaults: ROOM_DEFAULTS, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    expect(text("Depth cap").value).toBe("5");
    expect(text("Waiting messages for each agent").value).toBe("9");
  });
});

// #500: the room switch "Full auto for every agent" (docs/design-m3.md, section 19.7).
describe("the room switch Full auto for every agent", () => {
  function switchBox(): HTMLInputElement {
    return screen.getByRole("checkbox", { name: "Full auto for every agent" });
  }

  test("Start asks one confirmation that names the agents, then sends the switch", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await fillRoom();
    await addAgent("impl", { preset: "ask" });
    fireEvent.click(switchBox());
    // The row of the agent and the warning say Full auto at once.
    expect(row("impl").textContent).toContain("Full auto");
    const warning = screen.getByRole("complementary", { name: "Full auto warning" });
    expect(warning.textContent).toContain("Full auto for every agent is on");
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    const box = dialog("Turn on Full auto for every agent?");
    expect(
      within(box)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual(["impl"]);
    expect(box.textContent).toContain(FULL_AUTO_WARNING);
    await settle(() =>
      fireEvent.click(within(box).getByRole("button", { name: "Turn on Full auto" })),
    );
    expect(onCreate).toHaveBeenCalledTimes(1);
    const spec = lastSpec(onCreate);
    expect(spec.fullAuto).toBe(true);
    // The agent keeps its own preset: off gives it back.
    expect(spec.agents[0]?.permissionPreset).toBe("ask");
  });

  // Review of PR #516: the agent dialog of the wizard has the note of the switch.
  test("with the switch on, the agent dialog says that the agent runs on Full auto", async () => {
    renderWizard();
    await settle();
    await fillRoom();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    expect(within(dialog("Add agent")).queryByTestId("room-full-auto-note")).toBeNull();
    fireEvent.click(within(dialog("Add agent")).getByRole("button", { name: "Cancel" }));
    fireEvent.click(switchBox());
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const note = within(dialog("Add agent")).getByTestId("room-full-auto-note");
    expect(note.textContent).toContain(FULL_AUTO_NEW_AGENT_NOTE);
    const select = within(dialog("Add agent")).getByLabelText("Permission preset");
    expect(select.getAttribute("aria-describedby")?.split(" ")).toContain(note.id);
  });

  test("Cancel of the confirmation creates no room and keeps the form", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await fillRoom();
    await addAgent("impl");
    fireEvent.click(switchBox());
    await start();
    await settle(() =>
      fireEvent.click(
        within(dialog("Turn on Full auto for every agent?")).getByRole("button", {
          name: "Cancel",
        }),
      ),
    );
    expect(onCreate).not.toHaveBeenCalled();
    expect(switchBox().checked).toBe(true);
  });

  test("with the switch off, Start asks nothing and sends off", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await fillRoom();
    await addAgent("impl");
    await start();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(lastSpec(onCreate).fullAuto).toBe(false);
  });

  test("Save as template keeps the switch and asks no confirmation", async () => {
    const { api } = renderWizard();
    await settle();
    await fillRoom();
    await addAgent("impl");
    fireEvent.click(switchBox());
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save as template" })));
    await settle(() =>
      fireEvent.click(within(dialog("Save as template")).getByRole("button", { name: "Save" })),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    expect((api.saveTemplate.mock.calls.at(-1)?.[1] as NewRoom | undefined)?.fullAuto).toBe(true);
  });

  test("a template with the switch on asks the confirmation at Start", async () => {
    const api = makeApi({
      getTemplate: () =>
        Promise.resolve({ ...TEMPLATE, spec: { ...TEMPLATE_SPEC, fullAuto: true } }),
    });
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    expect(switchBox().checked).toBe(true);
    await start();
    expect(onCreate).not.toHaveBeenCalled();
    const box = dialog("Turn on Full auto for every agent?");
    expect(
      within(box)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual(["lead", "impl"]);
    await settle(() =>
      fireEvent.click(within(box).getByRole("button", { name: "Turn on Full auto" })),
    );
    expect(lastSpec(onCreate).fullAuto).toBe(true);
  });
});
