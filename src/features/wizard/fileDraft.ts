// The form of the New room wizard from a template file
// (docs/design-template-files.md, section 5; issue #665).
//
// The core reads and checks the file, and gives only the fields that the file
// has (`TemplateFile.room`, in the JSON form of `NewRoom`). This module fills
// each other field with the same functions that make a new room, a new agent
// (Add agent) and the start moderator. So a field that the file does not give
// has the value of a new room by construction.
//
// The fill copies each given key of a table over the value of a new room. It
// names no field of an agent or of the moderator, so a new field of `NewRoom`
// comes through with no change here.

import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewModerator } from "../../bindings/NewModerator";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RoomSettings } from "../../bindings/RoomSettings";
import type { TemplateFile } from "../../bindings/TemplateFile";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import {
  type AgentDraft,
  type ChosenFields,
  defaultProvider,
  emptyAgent,
  type ModeratorDraft,
  settingsDraft,
  startModerator,
  type WizardDraft,
} from "./draft";

type Table = Record<string, unknown>;

function isTable(value: unknown): value is Table {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** The entries of `table` with a value: in an agent or the moderator, `null` is "not given". */
function given(table: Table): Table {
  return Object.fromEntries(Object.entries(table).filter(([, value]) => value !== null));
}

/** The draft of the wizard from a file, and what the wizard needs to know about it. */
export type FileDraft = {
  draft: WizardDraft;
  /** The file has `settings`: the guardrails do not follow a later change of the room defaults. */
  guardrailsChosen: boolean;
  /** The note at the top of the form: it names the file. */
  note: string;
};

/**
 * One agent of the file: the agent of Add agent (the provider of its row and
 * the defaults for new agents), with the given fields over it. A given field
 * among the preset, the policy, the threshold and the worktree is chosen.
 */
function fileAgent(
  source: Table,
  index: number,
  providers: readonly ProviderStatus[],
  defaults: AgentDefaults,
): { agent: NewAgent; chosen: ChosenFields } {
  const values = given(source);
  const agent: NewAgent = {
    ...emptyAgent(defaultProvider(providers, index), defaults),
    ...(values as Partial<NewAgent>),
    isModerator: false,
  };
  return {
    agent,
    chosen: {
      preset: "permissionPreset" in values,
      policy: "contextPolicy" in values,
      threshold: "compactThreshold" in values,
      worktree: "worktree" in values,
    },
  };
}

/**
 * The moderator of the file: the start moderator, with the given fields over
 * it. A moderator whose provider, model or effort the file gives is fixed, as
 * the moderator of a template: the start values do not change it.
 */
function fileModerator(
  source: unknown,
  providers: readonly ProviderStatus[],
  defaults: AgentDefaults | undefined,
  names: readonly string[],
): ModeratorDraft {
  const start = startModerator(providers, defaults, names);
  if (!isTable(source)) return start;
  const values = given(source);
  const settings = isTable(values.settings) ? given(values.settings) : {};
  const value: NewModerator = {
    ...start.value,
    ...(typeof values.name === "string" ? { name: values.name } : {}),
    settings: {
      ...start.value.settings,
      ...(settings as Partial<NewModerator["settings"]>),
    },
  };
  const fixed = "provider" in settings || "model" in settings || "effort" in settings;
  return { value, fixed };
}

/**
 * The wizard draft of a template file. `newKey` gives the React key of each
 * agent. `roomDefaults`: the guardrails of a new room in the settings (M4),
 * else the built-in values.
 */
export function fileDraft(
  file: TemplateFile,
  providers: readonly ProviderStatus[],
  defaults: AgentDefaults | undefined,
  roomDefaults: RoomSettings | null | undefined,
  newKey: () => number,
): FileDraft {
  const room = file.room;
  const agentDefaults = defaults ?? BUILT_IN_DEFAULTS;
  const sources = Array.isArray(room.agents) ? room.agents.filter(isTable) : [];
  const agents: AgentDraft[] = sources.map((source, index) => ({
    key: newKey(),
    ...fileAgent(source, index, providers, agentDefaults),
  }));
  const moderator = fileModerator(
    room.moderator,
    providers,
    defaults,
    agents.map((item) => item.agent.name),
  );
  // In `settings`, `null` is "No limit" (issue #447): each given key stays.
  const givenSettings = isTable(room.settings) ? room.settings : null;
  const settings: RoomSettings = {
    ...(roomDefaults ?? DEFAULT_ROOM_SETTINGS),
    ...((givenSettings ?? {}) as Partial<RoomSettings>),
  };
  const repoPath = typeof room.repoPath === "string" ? room.repoPath : "";
  const baseBranch =
    typeof room.baseBranch === "string"
      ? { name: room.baseBranch, path: repoPath.trim(), bound: false }
      : null;
  const draft: WizardDraft = {
    name: typeof room.name === "string" ? room.name : "",
    brief: typeof room.brief === "string" ? room.brief : "",
    repoPath,
    baseBranch,
    settings: settingsDraft(settings),
    agents,
    moderator,
    fullAuto: room.fullAuto === true,
  };
  return { draft, guardrailsChosen: givenSettings !== null, note: fileNote(file, draft) };
}

/** The note of the wizard after an import: the file name, the template name and Full auto. */
export function fileNote(file: TemplateFile, draft: WizardDraft): string {
  const template = file.templateName != null ? ` (template "${file.templateName}")` : "";
  const parts = [
    `The form has the values of the file "${file.fileName}"${template}.`,
    "Each field that the file does not give has the value of a new room.",
    "Check each value before you start.",
  ];
  if (draft.fullAuto) {
    parts.push("The file turns on Full auto for every agent: Start asks you to confirm it.");
  } else if (draft.agents.some((item) => item.agent.permissionPreset === "full_auto")) {
    parts.push("The file puts one or more agents on Full auto.");
  }
  return parts.join(" ");
}
