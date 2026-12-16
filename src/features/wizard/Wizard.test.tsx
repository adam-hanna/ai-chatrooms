import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ModelOption } from "../../bindings/ModelOption";
import type { NewRoom } from "../../bindings/NewRoom";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RepoTrustInfo } from "../../bindings/RepoTrustInfo";
import type { RoomTemplate } from "../../bindings/RoomTemplate";
import type { TemplateSummary } from "../../bindings/TemplateSummary";
import { CoreError } from "../../core/errors";
import { deferred, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { rolePreset } from "../agentForm/rolePresets";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { DEFAULT_ROOM_SETTINGS, SETTINGS_LIMITS } from "../roomSettings/limits";
import { APPLIES_AT_START, TRUST_LABEL } from "../trust/RepoTrust";
import type { WizardApi } from "./api";
import { DEFAULT_MODERATOR_PROMPT, MAX_AGENTS } from "./draft";
import { Wizard, type WizardProps } from "./Wizard";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const READY_A = provider("a", { displayName: "Alpha CLI" });
const READY_B = provider("b", { displayName: "Beta CLI" });

const MODELS: ModelOption[] = [
  { id: "big", displayName: "Big", isDefault: true, effortLevels: ["low", "high"] },
];

function repoInfo(change: Partial<RepoInfo> = {}): RepoInfo {
  return {
    path: "/repo",
    isGit: true,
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

const TEMPLATE_SPEC: NewRoom = {
  name: "Parser",
  brief: "Write a parser.",
  repoPath: "/repo",
  baseBranch: "develop",
  settings: { ...DEFAULT_ROOM_SETTINGS, depthCap: 5, turnBudget: 200 },
  agents: [
    {
      name: "lead",
      role: "moderator",
      provider: "a",
      model: "big",
      effort: "low",
      prompt: "Lead the room.",
      isModerator: true,
      worktree: false,
      permissionPreset: "full_auto",
      contextPolicy: null,
      compactThreshold: null,
    },
    {
      name: "impl",
      role: "implementer",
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
  moderator: null,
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

function agentItem(index: number): HTMLElement {
  return screen.getByRole("listitem", { name: new RegExp(`^Agent ${index}:`) });
}

async function fillRoom(path = "/repo"): Promise<void> {
  fireEvent.change(text("Room name"), { target: { value: "Parser" } });
  fireEvent.change(text("Brief"), { target: { value: "Write a parser." } });
  fireEvent.change(text("Repository path"), { target: { value: path } });
  fireEvent.blur(text("Repository path"));
  await settle();
}

function nameAgent(index: number, name: string): void {
  fireEvent.change(text("Name", agentItem(index)), { target: { value: name } });
}

function lastSpec(onCreate: ReturnType<typeof renderWizard>["onCreate"]): NewRoom {
  const call = onCreate.mock.calls.at(-1);
  if (call === undefined) throw new Error("onCreate was not called");
  return call[0];
}

// The fields of a generated binding type, read from src/bindings/.
const bindings = import.meta.glob<string>(
  ["../../bindings/NewRoom.ts", "../../bindings/NewAgent.ts", "../../bindings/RoomSettings.ts"],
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

/** Checks a spec against the bindings and the rules of `hub/validate.rs`. */
function expectAcceptedSpec(spec: NewRoom, providerIds: string[]): void {
  // The JSON has exactly the fields of the bindings: no key of the form, no missing field.
  const json = JSON.parse(JSON.stringify(spec)) as Record<string, unknown>;
  expect(Object.keys(json).sort()).toEqual(bindingFields("NewRoom"));
  expect(Object.keys(spec.settings).sort()).toEqual(bindingFields("RoomSettings"));
  for (const agent of spec.agents) {
    expect(Object.keys(agent).sort()).toEqual(bindingFields("NewAgent"));
    expect(agent.name).toMatch(/^[a-z0-9-]{1,24}$/);
    expect(["all", "human"]).not.toContain(agent.name);
    expect(providerIds).toContain(agent.provider);
  }
  expect(new Set(spec.agents.map((agent) => agent.name)).size).toBe(spec.agents.length);
  expect(spec.agents.length).toBeGreaterThan(0);
  expect(spec.agents.length).toBeLessThanOrEqual(MAX_AGENTS);
  expect(spec.agents.filter((agent) => agent.isModerator).length).toBeLessThanOrEqual(1);
  expect(spec.name.trim()).toBe(spec.name);
  expect(spec.name.length).toBeGreaterThan(0);
  expect(spec.repoPath.startsWith("/")).toBe(true);
  for (const [key, range] of Object.entries(SETTINGS_LIMITS)) {
    const value = spec.settings[key as keyof typeof spec.settings];
    if (value === null) continue;
    expect(value).toBeGreaterThanOrEqual(range.min);
    expect(value).toBeLessThanOrEqual(range.max);
  }
}

describe("a new room from scratch", () => {
  test("Start sends a NewRoom that the core accepts", async () => {
    const { api, onCreate } = renderWizard();
    await settle();
    await fillRoom();
    expect(api.inspectRepo).toHaveBeenCalledWith("/repo");
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    // The git repository turns on the worktree of each agent (the default).
    fireEvent.click(within(agentItem(2)).getByRole("checkbox", { name: "Own git worktree" }));
    fireEvent.change(screen.getByLabelText("Base branch"), { target: { value: "develop" } });
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();

    expect(onCreate).toHaveBeenCalledTimes(1);
    const spec = lastSpec(onCreate);
    expectAcceptedSpec(spec, ["a", "b"]);
    expect(spec).toEqual({
      name: "Parser",
      brief: "Write a parser.",
      repoPath: "/repo",
      baseBranch: "develop",
      settings: DEFAULT_ROOM_SETTINGS,
      // M5 (docs/design-m5.md, section 13.3): the default moderator, on the
      // first usable provider.
      moderator: {
        name: "moderator",
        settings: {
          provider: "a",
          model: null,
          effort: null,
          prompt: DEFAULT_MODERATOR_PROMPT,
          contextPolicy: null,
          compactThreshold: null,
        },
      },
      agents: [
        {
          name: "impl",
          role: "",
          provider: "a",
          model: null,
          effort: null,
          prompt: "",
          isModerator: false,
          worktree: true,
          permissionPreset: BUILT_IN_DEFAULTS.permissionPreset,
          contextPolicy: BUILT_IN_DEFAULTS.workerPolicy,
          compactThreshold: BUILT_IN_DEFAULTS.compactThreshold,
        },
        {
          name: "reviewer",
          role: "",
          provider: "b",
          model: null,
          effort: null,
          prompt: "",
          isModerator: false,
          worktree: false,
          permissionPreset: BUILT_IN_DEFAULTS.permissionPreset,
          contextPolicy: BUILT_IN_DEFAULTS.workerPolicy,
          compactThreshold: BUILT_IN_DEFAULTS.compactThreshold,
        },
      ],
    });
  });

  test("a folder inside a repository becomes the top-level folder, and the wizard says so", async () => {
    const api = makeApi({
      inspectRepo: () => Promise.resolve(repoInfo({ path: "/repo/src" })),
    });
    renderWizard({ api });
    await settle();
    await fillRoom("/repo/src");
    expect(text("Repository path").value).toBe("/repo");
    expect(screen.getByText(/The path that you gave was \/repo\/src\./)).toBeTruthy();
    // The git state is of the new path: the worktree toggle stays enabled.
    const toggle = within(agentItem(1)).getByRole("checkbox", { name: "Own git worktree" });
    expect((toggle as HTMLInputElement).disabled).toBe(false);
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
    // The panel reads the top-level path of the check.
    expect(api.getRepoTrust).toHaveBeenLastCalledWith("/repo");
    const trust = screen.getByRole("checkbox", { name: TRUST_LABEL }) as HTMLInputElement;
    expect(trust.checked).toBe(false);
    expect(screen.getByText("Alpha: .alpha/settings.json")).toBeTruthy();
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

  test("a folder that is not a git repository disables the worktree toggles", async () => {
    const api = makeApi({ inspectRepo: () => Promise.resolve(NOT_GIT) });
    renderWizard({ api });
    await settle();
    await fillRoom("/plain");
    expect(screen.getByText(/^This folder is not a git repository/)).toBeTruthy();
    expect(screen.queryByLabelText("Base branch")).toBeNull();
    for (const index of [1, 2]) {
      const toggle = within(agentItem(index)).getByRole("checkbox", { name: "Own git worktree" });
      expect((toggle as HTMLInputElement).disabled).toBe(true);
    }
  });

  test("an edit of the path drops the old git state", async () => {
    renderWizard();
    await settle();
    await fillRoom();
    const toggle = within(agentItem(1)).getByRole("checkbox", { name: "Own git worktree" });
    fireEvent.click(toggle);
    fireEvent.change(text("Repository path"), { target: { value: "/other" } });
    expect((toggle as HTMLInputElement).disabled).toBe(true);
    expect(screen.queryByLabelText("Base branch")).toBeNull();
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

  test("Start with errors shows each error and sends nothing", async () => {
    const { onCreate } = renderWizard();
    await settle();
    fireEvent.click(within(agentItem(1)).getByRole("button", { name: "Done with agent 1" }));
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    expect(onCreate).not.toHaveBeenCalled();
    const summary = screen.getByText("Correct these fields:").parentElement as HTMLElement;
    expect(document.activeElement).toBe(summary);
    const items = within(summary)
      .getAllByRole("listitem")
      .map((item) => item.textContent);
    expect(items).toEqual([
      "Room name: Enter a room name.",
      "Repository path: Enter the path of the repository.",
      "Agent 1: Enter a name.",
      "Agent 2: Enter a name.",
    ]);
    // The agent with an error opens again.
    expect(within(agentItem(1)).getByLabelText("Name")).toBeTruthy();
  });

  test("a guardrail out of its range opens the guardrails and shows the error", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await fillRoom();
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    fireEvent.change(text("Depth cap"), { target: { value: "0" } });
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    expect(onCreate).not.toHaveBeenCalled();
    const range = SETTINGS_LIMITS.depthCap;
    expect(
      screen.getAllByText(new RegExp(`from ${range.min} to ${range.max}\\.$`)).length,
    ).toBeGreaterThan(0);
    const details = text("Depth cap").closest("details") as HTMLDetailsElement;
    expect(details.open).toBe(true);
  });

  test("a typo in the turn budget is refused, not read as no budget (review of PR #259)", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await fillRoom();
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    fireEvent.change(text("Turn budget"), { target: { value: "5oo" } });
    expect((text("Turn budget") as HTMLInputElement).value).toBe("5oo");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    expect(onCreate).not.toHaveBeenCalled();
    expect(text("Turn budget").getAttribute("aria-invalid")).toBe("true");
  });

  test("a refusal of the core shows its message near Start", async () => {
    const { onCreate } = renderWizard({
      onCreate: () => Promise.reject(new CoreError("invalid", "a room named Parser exists")),
    });
    await settle();
    await fillRoom();
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    expect(onCreate).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("alert").textContent).toBe(
      "The core refused the room: a room named Parser exists",
    );
    expect((screen.getByRole("button", { name: "Start" }) as HTMLButtonElement).disabled).toBe(
      false,
    );
  });

  test("Add agent adds an agent up to the limit, and Remove removes one", async () => {
    renderWizard();
    await settle();
    for (let count = 2; count < MAX_AGENTS; count += 1) {
      fireEvent.click(screen.getByRole("button", { name: "Add agent" }));
    }
    await settle();
    expect(screen.getAllByRole("listitem", { name: /^Agent \d+:/ })).toHaveLength(MAX_AGENTS);
    expect((screen.getByRole("button", { name: "Add agent" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
    fireEvent.click(screen.getByRole("button", { name: "Remove agent 1" }));
    expect(screen.getAllByRole("listitem", { name: /^Agent \d+:/ })).toHaveLength(MAX_AGENTS - 1);
  });

  test("an agent has no Moderator check box (M5: the moderator has its own dialog)", async () => {
    renderWizard();
    await settle();
    expect(within(agentItem(1)).queryByRole("checkbox", { name: "Moderator" })).toBeNull();
    expect(within(agentItem(2)).queryByRole("checkbox", { name: "Moderator" })).toBeNull();
  });

  test("Cancel calls onCancel", async () => {
    const { onCancel } = renderWizard();
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  test("the wizard has no launch environment select", async () => {
    renderWizard();
    await settle();
    expect(screen.queryByLabelText(/launch environment/i)).toBeNull();
  });
});

describe("Start uses a checked path (review of PR #251, P2-1)", () => {
  test("Start right after Use waits for the check, and sends the top-level folder", async () => {
    const check = deferred<RepoInfo>();
    const api = makeApi({ inspectRepo: () => check.promise });
    const template: RoomTemplate = {
      ...TEMPLATE,
      spec: { ...TEMPLATE_SPEC, repoPath: "/repo/sub", baseBranch: "develop" },
    };
    api.getTemplate.mockImplementation(() => Promise.resolve(template));
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Use" }));
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    // The check of the template path runs: nothing goes to the core yet.
    expect(onCreate).not.toHaveBeenCalled();
    expect(api.inspectRepo).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Starting…" })).toBeTruthy();

    await settle(() =>
      check.resolve(repoInfo({ path: "/repo/sub", toplevel: "/repo", branches: ["main"] })),
    );
    expect(onCreate).toHaveBeenCalledTimes(1);
    const spec = lastSpec(onCreate);
    expect(spec.repoPath).toBe("/repo");
    // The repository has no branch "develop".
    expect(spec.baseBranch).toBeNull();
  });

  test("Enter in the path field checks the path before the core gets it", async () => {
    const api = makeApi({
      inspectRepo: () => Promise.resolve(repoInfo({ path: "/repo/src" })),
    });
    const { onCreate } = renderWizard({ api });
    await settle();
    fireEvent.change(text("Room name"), { target: { value: "Parser" } });
    fireEvent.change(text("Repository path"), { target: { value: "/repo/src" } });
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    // Enter submits the form with no blur.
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
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    fireEvent.change(screen.getByLabelText("Base branch"), { target: { value: "develop" } });
    fail = true;
    fireEvent.click(screen.getByRole("button", { name: "Check" }));
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    expect(lastSpec(onCreate).baseBranch).toBeNull();
  });

  test("an edit of the path clears the base branch", async () => {
    const { onCreate, api } = renderWizard();
    await settle();
    await fillRoom();
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    fireEvent.change(screen.getByLabelText("Base branch"), { target: { value: "develop" } });
    fireEvent.change(text("Repository path"), { target: { value: "/other" } });
    fireEvent.change(text("Repository path"), { target: { value: "/repo" } });
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    expect(api.inspectRepo).toHaveBeenCalledTimes(1);
    expect(lastSpec(onCreate).baseBranch).toBeNull();
  });
});

describe("Full auto is visible (review of PR #251, P2-2)", () => {
  test("after Use, each closed agent row and the room show Full auto", async () => {
    renderWizard({ templates: [SUMMARY] });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Use" }));
    await settle();
    for (const index of [1, 2]) {
      const row = agentItem(index);
      expect(within(row).queryByLabelText("Name")).toBeNull();
      expect(
        within(row).getByText("Full auto: this agent runs commands without asking"),
      ).toBeTruthy();
    }
    const warning = screen.getByRole("complementary", { name: "Full auto warning" });
    expect(warning.textContent).toContain("Each agent runs on Full auto.");
  });
});

describe("the focus", () => {
  test("Escape closes the Save as template dialog, and the focus goes back", async () => {
    const { api } = renderWizard();
    await settle();
    await fillRoom();
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    fireEvent.click(screen.getByRole("button", { name: "Save as template" }));
    await settle();
    const dialog = screen.getByRole("dialog", { name: "Save as template" });
    fireEvent.keyDown(text("Template name", dialog), { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Save as template" }));
    expect(api.saveTemplate).not.toHaveBeenCalled();
  });
});

describe("templates", () => {
  test("Use fills the form from the template, and Start sends its spec", async () => {
    const { api, onCreate } = renderWizard({ templates: [SUMMARY] });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Use" }));
    await settle();
    expect(api.getTemplate).toHaveBeenCalledWith("t1");
    expect(api.inspectRepo).toHaveBeenCalledWith("/repo");
    expect(text("Room name").value).toBe("Parser");
    expect(text("Brief").value).toBe("Write a parser.");
    expect(text("Repository path").value).toBe("/repo");
    expect((screen.getByLabelText("Base branch") as HTMLSelectElement).value).toBe("develop");
    expect(agentItem(1).textContent).toContain("lead");
    expect(agentItem(2).textContent).toContain("impl");
    expect(screen.getByText(/the values of the template "Review pair"/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    // The template has no policy and no threshold: the defaults fill them.
    expect(lastSpec(onCreate)).toEqual({
      ...TEMPLATE_SPEC,
      agents: TEMPLATE_SPEC.agents.map((agent) => ({
        ...agent,
        contextPolicy: agent.isModerator
          ? BUILT_IN_DEFAULTS.moderatorPolicy
          : BUILT_IN_DEFAULTS.workerPolicy,
        compactThreshold: BUILT_IN_DEFAULTS.compactThreshold,
      })),
    });
    expectAcceptedSpec(lastSpec(onCreate), ["a", "b"]);
  });

  test("a template with a worktree and a folder that is not a repository turns the worktree off", async () => {
    const api = makeApi({ inspectRepo: () => Promise.resolve(NOT_GIT) });
    const { onCreate } = renderWizard({ api, templates: [SUMMARY] });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Use" }));
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    expect(lastSpec(onCreate).agents.map((agent) => agent.worktree)).toEqual([false, false]);
    expect(lastSpec(onCreate).baseBranch).toBeNull();
  });

  test("a getTemplate failure shows its message at the template", async () => {
    const api = makeApi({
      getTemplate: () => Promise.reject(new CoreError("not_found", "no template t1")),
    });
    renderWizard({ api, templates: [SUMMARY] });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Use" }));
    await settle();
    expect(screen.getByRole("alert").textContent).toBe(
      "The template could not be read: no template t1",
    );
  });

  test("Save as template saves the form as a template", async () => {
    const { api } = renderWizard();
    await settle();
    await fillRoom();
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    fireEvent.click(screen.getByRole("button", { name: "Save as template" }));
    await settle();
    const dialog = screen.getByRole("dialog", { name: "Save as template" });
    const name = text("Template name", dialog);
    expect(name.value).toBe("Parser");
    expect(document.activeElement).toBe(name);
    fireEvent.change(name, { target: { value: "Pair" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    await settle();
    expect(api.saveTemplate).toHaveBeenCalledTimes(1);
    const [savedName, spec, replace] = api.saveTemplate.mock.calls[0] ?? [];
    expect(savedName).toBe("Pair");
    expect(replace).toBe(false);
    expectAcceptedSpec(spec as NewRoom, ["a", "b"]);
    expect(screen.queryByRole("dialog")).toBeNull();
    // The new template shows in the list.
    expect(screen.getByText("Pair")).toBeTruthy();
  });

  test("a template name that exists asks to replace it", async () => {
    const api = makeApi({
      saveTemplate: (name, spec) =>
        Promise.resolve({ id: "t1", name, agentCount: spec.agents.length, brief: spec.brief }),
    });
    renderWizard({ api, templates: [SUMMARY] });
    await settle();
    await fillRoom();
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    fireEvent.click(screen.getByRole("button", { name: "Save as template" }));
    await settle();
    const dialog = screen.getByRole("dialog", { name: "Save as template" });
    fireEvent.change(text("Template name", dialog), { target: { value: "review PAIR" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    await settle();
    expect(api.saveTemplate).not.toHaveBeenCalled();
    const confirm = screen.getByRole("group", { name: "Replace the template" });
    expect(confirm.textContent).toContain("Review pair");
    fireEvent.click(within(confirm).getByRole("button", { name: "Replace" }));
    await settle();
    expect(api.saveTemplate).toHaveBeenCalledTimes(1);
    expect(api.saveTemplate.mock.calls[0]?.[0]).toBe("review PAIR");
    expect(api.saveTemplate.mock.calls[0]?.[2]).toBe(true);
    expect(screen.queryByRole("dialog")).toBeNull();
    // One row: the replaced template.
    expect(screen.getAllByRole("button", { name: "Use" })).toHaveLength(1);
    expect(screen.getByText("review PAIR")).toBeTruthy();
  });

  test("a saveTemplate failure keeps the dialog and shows the message", async () => {
    const api = makeApi({
      saveTemplate: () => Promise.reject(new CoreError("invalid", "the template needs a name")),
    });
    renderWizard({ api });
    await settle();
    await fillRoom();
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    fireEvent.click(screen.getByRole("button", { name: "Save as template" }));
    await settle();
    const dialog = screen.getByRole("dialog", { name: "Save as template" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    await settle();
    expect(within(dialog).getByRole("alert").textContent).toBe(
      "The template was not saved: the template needs a name",
    );
  });

  test("Save as template with errors in the form shows them and opens no dialog", async () => {
    const { api } = renderWizard();
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Save as template" }));
    await settle();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByText("Correct these fields:")).toBeTruthy();
    // A template may have no room name.
    expect(screen.queryByText("Room name: Enter a room name.")).toBeNull();
    expect(api.saveTemplate).not.toHaveBeenCalled();
  });

  test("Delete asks, then deletes the template", async () => {
    const { api } = renderWizard({ templates: [SUMMARY] });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(api.deleteTemplate).not.toHaveBeenCalled();
    const confirm = screen.getByRole("group", { name: "Delete the template Review pair" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Delete the template" }));
    await settle();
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

describe("the defaults for new agents (docs/design-m3.md, section 12)", () => {
  const ASK: AgentDefaults = {
    permissionPreset: "ask",
    workerPolicy: "manual",
    moderatorPolicy: "compact",
    compactThreshold: 60,
    worktree: false,
    roles: {},
  };

  test("each new agent takes the defaults", async () => {
    const { onCreate } = renderWizard({ defaults: ASK });
    await settle();
    await fillRoom();
    nameAgent(1, "lead");
    nameAgent(2, "impl");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    expect(
      lastSpec(onCreate).agents.map((agent) => [
        agent.permissionPreset,
        agent.contextPolicy,
        agent.compactThreshold,
        agent.worktree,
      ]),
    ).toEqual([
      ["ask", "manual", 60, false],
      ["ask", "manual", 60, false],
    ]);
    expect(screen.queryByRole("complementary", { name: "Full auto warning" })).toBeNull();
  });

  test("the worktree default applies when the folder is a git repository", async () => {
    renderWizard({ defaults: { ...ASK, worktree: true } });
    await settle();
    const toggle = () =>
      within(agentItem(1)).getByRole<HTMLInputElement>("checkbox", { name: "Own git worktree" });
    expect(toggle().checked).toBe(false);
    await fillRoom();
    expect(toggle().checked).toBe(true);
    // A choice of the user stays at the next check.
    fireEvent.click(toggle());
    fireEvent.click(screen.getByRole("button", { name: "Check" }));
    await settle();
    expect(toggle().checked).toBe(false);
  });

  test("a default of Full auto shows the badge on each agent and the warning", async () => {
    renderWizard({ defaults: { ...ASK, permissionPreset: "full_auto" } });
    await settle();
    for (const index of [1, 2]) {
      expect(
        within(agentItem(index)).getAllByText("Full auto: this agent runs commands without asking")
          .length,
      ).toBeGreaterThan(0);
    }
    const warning = screen.getByRole("complementary", { name: "Full auto warning" });
    expect(warning.textContent).toContain("Each agent runs on Full auto.");
    fireEvent.change(within(agentItem(1)).getByLabelText("Permission preset"), {
      target: { value: "edit_worktree" },
    });
    expect(warning.textContent).toContain("1 of 2 agents run on Full auto.");
  });
});

describe("defaults that arrive late (review round 1 of PR #302)", () => {
  test("they fill each field that the user did not set, and a notice shows before", async () => {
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
    // The user chooses the preset of agent 2 before the defaults come.
    fireEvent.change(within(agentItem(2)).getByLabelText("Permission preset"), {
      target: { value: "edit_worktree" },
    });
    fireEvent.change(within(agentItem(2)).getByLabelText("Permission preset"), {
      target: { value: "full_auto" },
    });
    const late: AgentDefaults = {
      permissionPreset: "ask",
      workerPolicy: "manual",
      moderatorPolicy: "compact",
      compactThreshold: 60,
      worktree: false,
      roles: {},
    };
    rerender(<Wizard {...props} defaults={late} />);
    await settle();
    expect(screen.queryByText(/has not read the saved defaults/)).toBeNull();
    await fillRoom();
    nameAgent(1, "lead");
    nameAgent(2, "impl");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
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

  test("with no defaults the agents start with Edit in worktree, never Full auto", async () => {
    renderWizard();
    await settle();
    for (const index of [1, 2]) {
      expect(
        (within(agentItem(index)).getByLabelText("Permission preset") as HTMLSelectElement).value,
      ).toBe("edit_worktree");
    }
    expect(screen.queryByRole("complementary", { name: "Full auto warning" })).toBeNull();
  });
});

describe("the defaults for new rooms (docs/design-m4.md, section 9; issue 5.1)", () => {
  const ROOM_DEFAULTS = {
    ...DEFAULT_ROOM_SETTINGS,
    depthCap: 7,
    concurrentTurns: 2,
    turnBudget: 90,
  };

  function rerenderWith(
    view: ReturnType<typeof renderWizard>,
    roomDefaults: WizardProps["roomDefaults"],
  ): void {
    view.rerender(
      <Wizard
        providers={[READY_A, READY_B]}
        templates={[SUMMARY]}
        api={view.api}
        onCreate={view.onCreate}
        onCancel={view.onCancel}
        roomDefaults={roomDefaults}
      />,
    );
  }

  async function start(view: ReturnType<typeof renderWizard>): Promise<NewRoom> {
    await fillRoom();
    nameAgent(1, "impl");
    nameAgent(2, "reviewer");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Start" })));
    return lastSpec(view.onCreate);
  }

  test("the room defaults fill the guardrails of the new room", async () => {
    const view = renderWizard({ roomDefaults: ROOM_DEFAULTS });
    await settle();
    expect(text("Depth cap").value).toBe("7");
    expect(text("Turn budget").value).toBe("90");
    const spec = await start(view);
    expectAcceptedSpec(spec, ["a", "b"]);
    expect(spec.settings).toEqual(ROOM_DEFAULTS);
  });

  test("with no room defaults the wizard uses the built-in values, and fills them when they arrive", async () => {
    const view = renderWizard({ roomDefaults: null, templates: [SUMMARY] });
    await settle();
    expect(text("Depth cap").value).toBe(String(DEFAULT_ROOM_SETTINGS.depthCap));
    rerenderWith(view, ROOM_DEFAULTS);
    await settle();
    expect(text("Depth cap").value).toBe("7");
    const spec = await start(view);
    expect(spec.settings).toEqual(ROOM_DEFAULTS);
  });

  test("a guardrail that the user changed stays when the room defaults arrive", async () => {
    const view = renderWizard({ roomDefaults: null, templates: [SUMMARY] });
    await settle();
    fireEvent.change(text("Depth cap"), { target: { value: "3" } });
    rerenderWith(view, ROOM_DEFAULTS);
    await settle();
    expect(text("Depth cap").value).toBe("3");
    // The fill stops for the whole form: the user owns the guardrails now.
    expect(text("Concurrent turns").value).toBe(String(DEFAULT_ROOM_SETTINGS.concurrentTurns));
  });

  test("the guardrails of a template win over the room defaults", async () => {
    const view = renderWizard({ roomDefaults: ROOM_DEFAULTS, templates: [SUMMARY] });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    expect(text("Depth cap").value).toBe("5");
    rerenderWith(view, { ...ROOM_DEFAULTS, depthCap: 8 });
    await settle();
    expect(text("Depth cap").value).toBe("5");
    expect(text("Turn budget").value).toBe("200");
  });
});

describe("the moderator of a new room (docs/design-m5.md, section 13.3; issue 0.1b)", () => {
  const MODERATOR_SPEC: NewRoom = {
    ...TEMPLATE_SPEC,
    agents: TEMPLATE_SPEC.agents.map((agent) => ({ ...agent, isModerator: false })),
    moderator: {
      name: "chair",
      settings: {
        provider: "b",
        model: null,
        effort: null,
        prompt: "Keep the agents on the brief.",
        contextPolicy: null,
        compactThreshold: null,
      },
    },
  };

  function withTemplate(spec: NewRoom) {
    return renderWizard({
      api: makeApi({ getTemplate: () => Promise.resolve({ ...TEMPLATE, spec }) }),
      templates: [SUMMARY],
    });
  }

  async function applyTemplateAndStart(): Promise<HTMLElement | null> {
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use" })));
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    return screen.queryByText("Correct these fields:")?.parentElement ?? null;
  }

  function summaryItems(summary: HTMLElement | null): string[] {
    if (summary === null) throw new Error("no error summary");
    return within(summary)
      .getAllByRole("listitem")
      .map((item) => item.textContent ?? "");
  }

  test("the default prompt of the moderator is the preset of the role moderator", () => {
    expect(rolePreset("moderator")?.prompt).toBe(DEFAULT_MODERATOR_PROMPT);
  });

  test("an agent with the name of the default moderator has an error at its row", async () => {
    const { onCreate } = renderWizard();
    await settle();
    await fillRoom();
    nameAgent(1, "moderator");
    nameAgent(2, "reviewer");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await settle();
    expect(onCreate).not.toHaveBeenCalled();
    const summary = screen.getByText("Correct these fields:").parentElement as HTMLElement;
    expect(summaryItems(summary)).toEqual(['Agent 1: Another agent has the name "moderator".']);
  });

  test("the moderator of a template shows as a hint and goes to the core", async () => {
    const { onCreate } = withTemplate(MODERATOR_SPEC);
    expect(await applyTemplateAndStart()).toBeNull();
    expect(screen.getByText('This room gets the moderator "chair".')).toBeTruthy();
    expect(lastSpec(onCreate).moderator).toEqual(MODERATOR_SPEC.moderator);
  });

  test("an agent with the name of the moderator of a template has an error", async () => {
    const spec: NewRoom = {
      ...MODERATOR_SPEC,
      agents: MODERATOR_SPEC.agents.map((agent, index) =>
        index === 0 ? { ...agent, name: "chair" } : agent,
      ),
    };
    const { onCreate } = withTemplate(spec);
    expect(summaryItems(await applyTemplateAndStart())).toEqual([
      'Agent 1: Another agent has the name "chair".',
    ]);
    expect(onCreate).not.toHaveBeenCalled();
  });

  test("a moderator of a template with an unknown provider or a reserved name has an error", async () => {
    const cases: [NewRoom["moderator"], string][] = [
      [
        { name: "chair", settings: { ...requireModerator().settings, provider: "gone" } },
        "Moderator: Choose a provider.",
      ],
      [{ ...requireModerator(), name: "human" }, 'Moderator: The name "human" is reserved.'],
      [
        { ...requireModerator(), name: "Bad Name" },
        "Moderator: Use 1 to 24 lowercase letters, digits and hyphens.",
      ],
    ];
    for (const [moderator, error] of cases) {
      const { onCreate, unmount } = withTemplate({ ...MODERATOR_SPEC, moderator });
      expect(summaryItems(await applyTemplateAndStart())).toEqual([error]);
      expect(onCreate).not.toHaveBeenCalled();
      unmount();
    }
  });

  function requireModerator(): NonNullable<NewRoom["moderator"]> {
    const moderator = MODERATOR_SPEC.moderator;
    if (moderator === null) throw new Error("no moderator");
    return moderator;
  }
});
