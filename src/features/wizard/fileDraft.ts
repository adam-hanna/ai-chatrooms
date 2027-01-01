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
// comes through with no change here. Two steps of the forms also apply, with
// the functions of the forms: the role preset of an agent (its description,
// its prompt and its role default) and the start values of the moderator.
// As in the agent form, the model and the effort of a role default wait for
// the model list of the provider: the wizard reads it after the import and
// calls `withRoleModels`.

import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { Effort } from "../../bindings/Effort";
import type { ModelOption } from "../../bindings/ModelOption";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewModerator } from "../../bindings/NewModerator";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RoomSettings } from "../../bindings/RoomSettings";
import type { TemplateFile } from "../../bindings/TemplateFile";
import { ROLE_MODEL_GONE_NOTE, ROLE_MODEL_UNREAD_NOTE, roleFill } from "../agentForm/AgentForm";
import { aboutForRole, agentRolePreset, promptForRole } from "../agentForm/rolePresets";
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
  note: NotePart[];
  /** The model and the effort that a role default gave: the wizard checks them ({@link withRoleModels}). */
  roleFills: RoleModelFill[];
};

/**
 * The model and the effort that a role default gave an agent of the file.
 * The agent form checks them against the model list of the provider
 * (`roleFill`); the wizard does the same when the list comes.
 */
export type RoleModelFill = {
  /** The React key of the agent in the draft. */
  key: number;
  name: string;
  provider: string;
  /** The parts that the role default set (`null`: not set). */
  fill: { model: string | null; effort: Effort | null };
  /** The model and the effort of the agent after the import. */
  model: string | null;
  effort: Effort | null;
};

/**
 * One part of a note of the wizard. A text of the file (the template name,
 * the file name, a path) is `untrusted`: the wizard shows it isolated, as
 * the template list does.
 */
export type NotePart = string | { untrusted: string };

/**
 * The role preset of an agent of the file, as the role field of the agent
 * form applies it (AgentForm.tsx, the role `onChange`): for a role that is a
 * preset (in any case), the preset description and prompt, and the role
 * default of the settings (the provider, the model and the effort). Only
 * the fields that the file does not give change. As in the form, a provider
 * or a model of the file keeps the provider, and a role default with a
 * provider that is not usable does not apply. `fill` names the model and
 * the effort that the role default set: as in the form, they wait for the
 * model list of the provider ({@link withRoleModels}).
 */
function withRolePreset(
  agent: NewAgent,
  values: Table,
  providers: readonly ProviderStatus[],
  defaults: AgentDefaults,
): { agent: NewAgent; fill: RoleModelFill["fill"] | null } {
  const preset = agentRolePreset(agent.role)?.role;
  if (preset === undefined) return { agent, fill: null };
  const next: NewAgent = {
    ...agent,
    about: "about" in values ? agent.about : aboutForRole(agent.role, ""),
    prompt: "prompt" in values ? agent.prompt : promptForRole(agent.role, ""),
  };
  const role = Object.hasOwn(defaults.roles, preset) ? defaults.roles[preset] : undefined;
  if (role === undefined) return { agent: next, fill: null };
  if (role.provider !== null && role.provider !== next.provider) {
    if ("provider" in values || "model" in values) return { agent: next, fill: null };
    const status = providers.find((item) => item.id === role.provider);
    if (status === undefined || !status.usable) return { agent: next, fill: null };
    next.provider = role.provider;
  }
  const fill = {
    model: !("model" in values) ? role.model : null,
    effort: !("effort" in values) ? role.effort : null,
  };
  if (fill.model !== null) next.model = fill.model;
  if (fill.effort !== null) next.effort = fill.effort;
  return { agent: next, fill: fill.model === null && fill.effort === null ? null : fill };
}

/**
 * One agent of the file: the agent of Add agent (the provider of its row and
 * the defaults for new agents), with the given fields over it, and its role
 * preset ({@link withRolePreset}). A given field among the preset, the
 * policy, the threshold and the worktree is chosen.
 */
function fileAgent(
  source: Table,
  index: number,
  providers: readonly ProviderStatus[],
  defaults: AgentDefaults,
): { agent: NewAgent; chosen: ChosenFields; fill: RoleModelFill["fill"] | null } {
  const values = given(source);
  const { agent, fill } = withRolePreset(
    {
      ...emptyAgent(defaultProvider(providers, index), defaults),
      ...(values as Partial<NewAgent>),
      isModerator: false,
    },
    values,
    providers,
    defaults,
  );
  return {
    agent,
    fill,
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
 * it. A moderator whose model or effort the file gives is fixed, as the
 * moderator of a template: the start values do not change it. A provider
 * with no model and no effort is chosen: the wizard gives the start values
 * of that provider (its moderator model and effort), as the dialog does
 * after a change of the provider.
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
  const fixed = "model" in settings || "effort" in settings;
  if (!fixed && "provider" in settings) {
    return {
      value: { ...value, settings: { ...value.settings, model: null, effort: null } },
      fixed,
      providerChosen: true,
    };
  }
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
  const roleFills: RoleModelFill[] = [];
  const agents: AgentDraft[] = sources.map((source, index) => {
    const key = newKey();
    const { agent, chosen, fill } = fileAgent(source, index, providers, agentDefaults);
    if (fill !== null) {
      const { name, provider, model, effort } = agent;
      roleFills.push({ key, name, provider, fill, model, effort });
    }
    return { key, agent, chosen };
  });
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
  return {
    draft,
    guardrailsChosen: givenSettings !== null,
    note: fileNote(file, draft),
    roleFills,
  };
}

/**
 * The draft after the model list of `provider` came (`null`: the list could
 * not be read): the model and the effort of the role default of each agent
 * of `fills` on that provider, checked as the agent form checks them
 * (`roleFill`). A model that the list does not have goes back to the default
 * of the CLI, and an effort stays only when the model has the level. An
 * agent that the user changed or removed after the import keeps its values.
 * `dropped` holds the fill of each agent of the draft whose model the check
 * took away: the note names only these ({@link roleModelNote}).
 */
export function withRoleModels(
  draft: WizardDraft,
  fills: readonly RoleModelFill[],
  provider: string,
  list: ModelOption[] | null,
): { draft: WizardDraft; dropped: RoleModelFill[] } {
  let changed = false;
  const dropped: RoleModelFill[] = [];
  const agents = draft.agents.map((item) => {
    const fill = fills.find((entry) => entry.key === item.key && entry.provider === provider);
    const agent = item.agent;
    if (
      fill === undefined ||
      agent.provider !== provider ||
      agent.model !== fill.model ||
      agent.effort !== fill.effort
    ) {
      return item;
    }
    const result = roleFill(list, fill.fill, agent);
    if (result.model === agent.model && result.effort === agent.effort) return item;
    changed = true;
    if (result.model !== agent.model) dropped.push(fill);
    return { ...item, agent: { ...agent, model: result.model, effort: result.effort } };
  });
  return { draft: changed ? { ...draft, agents } : draft, dropped };
}

/**
 * The note of {@link withRoleModels}: each agent whose role model the check
 * took away, because the list does not have it or could not be read.
 */
export function roleModelNote(
  dropped: readonly RoleModelFill[],
  list: ModelOption[] | null,
): NotePart[] {
  const parts: NotePart[] = [];
  for (const entry of dropped) {
    parts.push(
      ' Agent "',
      { untrusted: entry.name },
      `": ${list === null ? ROLE_MODEL_UNREAD_NOTE : `${ROLE_MODEL_GONE_NOTE} The form uses the default model of the CLI.`}`,
    );
  }
  return parts;
}

/**
 * The note of the wizard after an import: the file name, the template name,
 * a repository path outside the folder of the file, and Full auto.
 */
export function fileNote(file: TemplateFile, draft: WizardDraft): NotePart[] {
  const parts: NotePart[] = [
    'The form has the values of the file "',
    { untrusted: file.fileName },
    '"',
  ];
  if (file.templateName != null) {
    parts.push(' (template "', { untrusted: file.templateName }, '")');
  }
  parts.push(
    ". Each field that the file does not give has the value of a new room. Check each value before you start.",
  );
  if (file.repoPathOutside) {
    parts.push(
      " The repository path ",
      { untrusted: draft.repoPath },
      " is outside the folder of the file. The app does not open it until you click Check, Start or Save as template, or leave the path field.",
    );
  }
  if (draft.fullAuto) {
    parts.push(" The file turns on Full auto for every agent: Start asks you to confirm it.");
  } else if (draft.agents.some((item) => item.agent.permissionPreset === "full_auto")) {
    parts.push(" The file puts one or more agents on Full auto.");
  }
  return parts;
}

/** The text of a note, for a test or a label. */
export function noteText(parts: readonly NotePart[]): string {
  return parts.map((part) => (typeof part === "string" ? part : part.untrusted)).join("");
}
