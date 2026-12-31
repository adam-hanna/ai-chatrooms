// The form of the wizard from a template file (docs/design-template-files.md,
// section 5; issue #665): a field that the file does not give has the value
// of a new room, of Add agent and of the start moderator.

import { describe, expect, test } from "vitest";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewModerator } from "../../bindings/NewModerator";
import type { RoomSettings } from "../../bindings/RoomSettings";
import type { TemplateFile } from "../../bindings/TemplateFile";
import { provider } from "../../state/testing";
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
import { fileDraft } from "./fileDraft";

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
    expect(result.note).toContain('the file "short.toml"');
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
    expect(result.note).toBe(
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
    expect(result.note).toContain("one or more agents on Full auto");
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
});
