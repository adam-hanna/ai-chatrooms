// The form of the wizard from a template file (docs/design-template-files.md,
// section 5; issue #665): a field that the file does not give has the value
// of a new room, of Add agent and of the start moderator.

import { describe, expect, test } from "vitest";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ModelOption } from "../../bindings/ModelOption";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewModerator } from "../../bindings/NewModerator";
import type { RoomSettings } from "../../bindings/RoomSettings";
import type { TemplateFile } from "../../bindings/TemplateFile";
import { provider } from "../../state/testing";
import { aboutForRole, agentRolePreset, promptForRole } from "../agentForm/rolePresets";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import {
  ALL_CHOSEN,
  defaultProvider,
  emptyAgent,
  emptyDraft,
  NOTHING_CHOSEN,
  settingsDraft,
  startModerator,
} from "./draft";
import { fileDraft, noteText, roleModelNote, withRoleModels } from "./fileDraft";

const PROVIDERS = [provider("a"), provider("b"), provider("off", { usable: false })];

/** Defaults that differ from the built-in ones, so that the test sees their use. */
const DEFAULTS: AgentDefaults = {
  permissionPreset: "ask",
  workerPolicy: "restart",
  moderatorPolicy: "manual",
  compactThreshold: 60,
  worktree: false,
  roles: {},
};

const ROOM_DEFAULTS: RoomSettings = { ...DEFAULT_ROOM_SETTINGS, depthCap: 7, turnBudget: 40 };

function keys(): () => number {
  let next = 0;
  return () => {
    next += 1;
    return next;
  };
}

/** Reads a file of the repository with Node (`process.getBuiltinModule`). */
function readRepoFile(relative: string): string {
  const node: unknown = Reflect.get(globalThis, "process");
  const load =
    typeof node === "object" && node !== null ? Reflect.get(node, "getBuiltinModule") : null;
  if (typeof load !== "function") throw new Error("the tests need Node");
  const fs: unknown = Reflect.apply(load, node, ["node:fs"]);
  const read = typeof fs === "object" && fs !== null ? Reflect.get(fs, "readFileSync") : null;
  if (typeof read !== "function") throw new Error("no readFileSync");
  const text: unknown = Reflect.apply(read, fs, [new URL(relative, import.meta.url), "utf8"]);
  if (typeof text !== "string") throw new Error(`cannot read ${relative}`);
  return text;
}

/** The short example as the core gives it (`site/public/templates/short.toml`). */
const SHORT: TemplateFile = {
  fileName: "short.toml",
  templateName: null,
  room: {
    name: "docs-pass",
    brief: "Read the README and fix each wrong command.",
    agents: [{ name: "writer", role: "Technical writer" }],
  },
  repoPathOutside: false,
};

describe("fileDraft", () => {
  test("a short file gives the form of a new room, but for its fields", () => {
    const result = fileDraft(SHORT, PROVIDERS, DEFAULTS, ROOM_DEFAULTS, keys());
    const fresh = emptyDraft(PROVIDERS, DEFAULTS);
    expect(result.draft).toEqual({
      ...fresh,
      name: "docs-pass",
      brief: "Read the README and fix each wrong command.",
      settings: settingsDraft(ROOM_DEFAULTS),
      agents: [
        {
          key: 1,
          agent: {
            // The agent of Add agent for the first row.
            ...emptyAgent(defaultProvider(PROVIDERS, 0), DEFAULTS),
            name: "writer",
            role: "Technical writer",
          },
          chosen: NOTHING_CHOSEN,
        },
      ],
      moderator: startModerator(PROVIDERS, DEFAULTS, ["writer"]),
    });
    // The guardrails follow a later change of the room defaults, as a new room.
    expect(result.guardrailsChosen).toBe(false);
    expect(noteText(result.note)).toContain('the file "short.toml"');
  });

  test("with no defaults of the settings, the built-in values fill the form", () => {
    const result = fileDraft(SHORT, PROVIDERS, undefined, null, keys());
    expect(result.draft.settings).toEqual(settingsDraft(DEFAULT_ROOM_SETTINGS));
    expect(result.draft.agents[0]?.agent).toEqual({
      ...emptyAgent(defaultProvider(PROVIDERS, 0)),
      name: "writer",
      role: "Technical writer",
    });
  });

  test("each agent gets the provider of its row, as Add agent", () => {
    const file: TemplateFile = {
      ...SHORT,
      room: { agents: [{ name: "x" }, { name: "y" }, { name: "z" }] },
    };
    const providers = fileDraft(file, PROVIDERS, DEFAULTS, null, keys()).draft.agents.map(
      (item) => item.agent.provider,
    );
    expect(providers).toEqual([0, 1, 2].map((index) => defaultProvider(PROVIDERS, index)));
  });

  test("the full example gives each field, and each default field is chosen", () => {
    const parsed: unknown = JSON.parse(readRepoFile("../../../site/public/templates/full.json"));
    if (typeof parsed !== "object" || parsed === null) throw new Error("not a table");
    const { version: _version, templateName, ...room } = parsed as Record<string, unknown>;
    const file: TemplateFile = {
      fileName: "full.json",
      templateName: typeof templateName === "string" ? templateName : null,
      room,
      repoPathOutside: false,
    };
    const result = fileDraft(file, PROVIDERS, DEFAULTS, ROOM_DEFAULTS, keys());
    const agents = room.agents as NewAgent[];
    expect(result.draft.agents.map((item) => item.agent)).toEqual(
      agents.map((agent) => ({ ...agent, isModerator: false })),
    );
    expect(result.draft.agents.map((item) => item.chosen)).toEqual(agents.map(() => ALL_CHOSEN));
    expect(result.draft.moderator).toEqual({ value: room.moderator as NewModerator, fixed: true });
    expect(result.draft.settings).toEqual(settingsDraft(room.settings as RoomSettings));
    expect(result.guardrailsChosen).toBe(true);
    expect(result.draft.fullAuto).toBe(true);
    expect(result.draft.baseBranch).toEqual({
      name: room.baseBranch,
      path: room.repoPath,
      bound: false,
    });
    expect(noteText(result.note)).toBe(
      'The form has the values of the file "full.json" (template "Billing team"). Each field ' +
        "that the file does not give has the value of a new room. Check each value before you " +
        "start. The file turns on Full auto for every agent: Start asks you to confirm it.",
    );
  });

  test("null in an agent is the default, and null in the guardrails is No limit", () => {
    const file: TemplateFile = {
      ...SHORT,
      room: {
        agents: [{ name: "a", model: null, compactThreshold: null, permissionPreset: "full_auto" }],
        settings: { depthCap: null },
      },
    };
    const result = fileDraft(file, PROVIDERS, DEFAULTS, ROOM_DEFAULTS, keys());
    const item = result.draft.agents[0];
    expect(item?.agent.compactThreshold).toBe(DEFAULTS.compactThreshold);
    expect(item?.chosen).toEqual({ ...NOTHING_CHOSEN, preset: true });
    expect(result.draft.settings).toEqual(settingsDraft({ ...ROOM_DEFAULTS, depthCap: null }));
    expect(result.draft.settings.noLimit.depthCap).toBe(true);
    expect(noteText(result.note)).toContain("one or more agents on Full auto");
  });

  test("a moderator with only a prompt keeps the start values and is not fixed", () => {
    const file: TemplateFile = {
      ...SHORT,
      room: { moderator: { settings: { prompt: "Decide." } } },
    };
    const start = startModerator(PROVIDERS, DEFAULTS, []);
    const result = fileDraft(file, PROVIDERS, DEFAULTS, null, keys());
    expect(result.draft.moderator).toEqual({
      value: { ...start.value, settings: { ...start.value.settings, prompt: "Decide." } },
      fixed: false,
    });
  });

  test("a moderator with only a provider is not fixed and follows that provider", () => {
    const file: TemplateFile = {
      ...SHORT,
      room: { moderator: { settings: { provider: "b" } } },
    };
    const result = fileDraft(file, PROVIDERS, DEFAULTS, null, keys());
    expect(result.draft.moderator.fixed).toBe(false);
    expect(result.draft.moderator.providerChosen).toBe(true);
    expect(result.draft.moderator.value.settings).toMatchObject({
      provider: "b",
      model: null,
      effort: null,
    });
    // A model or an effort fixes the moderator.
    for (const settings of [{ provider: "b", model: "m" }, { effort: "low" }]) {
      const fixed = fileDraft(
        { ...SHORT, room: { moderator: { settings } } },
        PROVIDERS,
        DEFAULTS,
        null,
        keys(),
      );
      expect(fixed.draft.moderator.fixed).toBe(true);
      expect(fixed.draft.moderator.providerChosen).toBeUndefined();
    }
  });

  test("a role preset fills the description, the prompt and the role default of each field the file does not give", () => {
    const reviewer = agentRolePreset("reviewer");
    if (reviewer === undefined) throw new Error("no reviewer preset");
    const defaults: AgentDefaults = {
      ...DEFAULTS,
      roles: { reviewer: { provider: "b", model: "big", effort: "high" } },
    };
    const file: TemplateFile = {
      ...SHORT,
      room: {
        agents: [
          { name: "x", role: "Reviewer" },
          { name: "y", role: "reviewer", prompt: "", provider: "a" },
          { name: "z", role: "reviewer", about: "Mine.", effort: "low" },
          { name: "w", role: "Technical writer" },
        ],
      },
    };
    const [x, y, z, w] = fileDraft(file, PROVIDERS, defaults, null, keys()).draft.agents.map(
      (item) => item.agent,
    );
    // As the role field of the agent form: the preset texts and the role default.
    expect(x).toMatchObject({
      about: aboutForRole("reviewer", ""),
      prompt: promptForRole("reviewer", ""),
      provider: "b",
      model: "big",
      effort: "high",
    });
    expect(x?.prompt).toBe(reviewer.prompt);
    // A given empty prompt stays; a given provider keeps the provider, and the
    // model and the effort of a default of another provider do not apply.
    expect(y).toMatchObject({
      prompt: "",
      about: reviewer.about,
      provider: "a",
      model: null,
      effort: null,
    });
    expect(z).toMatchObject({
      about: "Mine.",
      prompt: reviewer.prompt,
      provider: "b",
      model: "big",
      effort: "low",
    });
    // A free-text role gets nothing.
    expect(w).toMatchObject({ about: "", prompt: "" });
  });

  test("the model check of a role default is roleFill of the agent form, on unchanged agents only", () => {
    const defaults: AgentDefaults = {
      ...DEFAULTS,
      roles: { reviewer: { provider: "a", model: "gone", effort: "high" } },
    };
    const file: TemplateFile = {
      ...SHORT,
      room: {
        agents: [
          { name: "x", role: "reviewer", provider: "a" },
          { name: "y", role: "reviewer", provider: "a", model: "fast" },
          { name: "z", role: "Technical writer", provider: "a" },
        ],
      },
    };
    const result = fileDraft(file, PROVIDERS, defaults, null, keys());
    const [x, y] = result.draft.agents;
    expect(result.roleFills).toEqual([
      {
        key: x?.key,
        name: "x",
        provider: "a",
        fill: { model: "gone", effort: "high" },
        model: "gone",
        effort: "high",
      },
      {
        key: y?.key,
        name: "y",
        provider: "a",
        fill: { model: null, effort: "high" },
        model: "fast",
        effort: "high",
      },
    ]);
    const list: ModelOption[] = [
      { id: "big", displayName: "Big", isDefault: true, effortLevels: ["low", "high"] },
      { id: "fast", displayName: "Fast", isDefault: false, effortLevels: ["low"] },
    ];
    const checked = withRoleModels(result.draft, result.roleFills, "a", list);
    expect(checked.draft.agents.map((item) => [item.agent.model, item.agent.effort])).toEqual([
      [null, "high"],
      ["fast", null],
      [null, null],
    ]);
    // Only "x" lost its model; "y" lost only its effort.
    expect(checked.dropped.map((entry) => entry.name)).toEqual(["x"]);
    expect(noteText(roleModelNote(checked.dropped, list))).toBe(
      ' Agent "x": The default model of this role is no longer offered. The form uses the default model of the CLI.',
    );
    // Another provider, and a second answer, change nothing.
    expect(withRoleModels(result.draft, result.roleFills, "b", list)).toEqual({
      draft: result.draft,
      dropped: [],
    });
    expect(withRoleModels(checked.draft, result.roleFills, "a", list).draft).toBe(checked.draft);
    // No list: the model goes back to the default of the CLI, with the note of the form.
    const unread = withRoleModels(result.draft, result.roleFills, "a", null);
    expect(unread.draft.agents[0]?.agent).toMatchObject({ model: null, effort: "high" });
    expect(noteText(roleModelNote(unread.dropped, null))).toContain(
      "The model list could not be read",
    );
    // An agent that the user changed or removed after the import keeps its
    // values, and the note does not name it.
    const edited = {
      ...result.draft,
      agents: result.draft.agents.map((item, index) =>
        index === 0 ? { ...item, agent: { ...item.agent, effort: "low" as const } } : item,
      ),
    };
    const afterEdit = withRoleModels(edited, result.roleFills, "a", list);
    expect(afterEdit.draft.agents[0]?.agent).toMatchObject({ model: "gone", effort: "low" });
    expect(afterEdit.dropped).toEqual([]);
    const removed = { ...result.draft, agents: result.draft.agents.slice(1) };
    expect(withRoleModels(removed, result.roleFills, "a", list).dropped).toEqual([]);
  });

  test("a role default with a provider that is not usable does not apply", () => {
    const defaults: AgentDefaults = {
      ...DEFAULTS,
      roles: { reviewer: { provider: "off", model: "big", effort: "high" } },
    };
    const file: TemplateFile = { ...SHORT, room: { agents: [{ name: "x", role: "reviewer" }] } };
    const agent = fileDraft(file, PROVIDERS, defaults, null, keys()).draft.agents[0]?.agent;
    expect(agent).toMatchObject({
      provider: defaultProvider(PROVIDERS, 0),
      model: null,
      effort: null,
    });
  });

  test("the note names a path outside the folder of the file, as an untrusted part", () => {
    const file: TemplateFile = {
      ...SHORT,
      room: { repoPath: "/other/repo" },
      repoPathOutside: true,
    };
    const note = fileDraft(file, PROVIDERS, DEFAULTS, null, keys()).note;
    expect(note).toContainEqual({ untrusted: "/other/repo" });
    expect(note).toContainEqual({ untrusted: "short.toml" });
    expect(noteText(note)).toContain(
      "The repository path /other/repo is outside the folder of the file.",
    );
    expect(
      noteText(
        fileDraft({ ...file, repoPathOutside: false }, PROVIDERS, DEFAULTS, null, keys()).note,
      ),
    ).not.toContain("outside");
  });
});
