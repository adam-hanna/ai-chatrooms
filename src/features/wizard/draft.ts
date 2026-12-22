// The draft of the New room wizard and its checks (PRD F1; docs/design-m2.md,
// section 10; docs/design-m5.md, sections 13.3 and 15.1). The core does the
// same checks (`hub/validate.rs`) and is the authority. These checks only
// give the user a fast answer before the call.

import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewModerator } from "../../bindings/NewModerator";
import type { NewRoom } from "../../bindings/NewRoom";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoomSettings } from "../../bindings/RoomSettings";
import { moderatorStartProvider } from "../agentForm/moderatorStart";
import {
  kbText,
  ROOM_PROMPT_LIMIT_BYTES,
  ROOM_PROMPT_LIMIT_KB,
  textBytes,
} from "../agentForm/promptSize";
import { MODERATOR_ABOUT, MODERATOR_PROMPT, MODERATOR_ROLE } from "../agentForm/rolePresets";
import {
  type AgentErrors,
  agentErrors,
  agentNameError,
  hasErrors,
  providerError,
  trimAbout,
} from "../agentForm/validate";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { ROOM_SETTING_FIELDS, settingError } from "../roomSettings/form";
import { DEFAULT_ROOM_SETTINGS, SETTINGS_LIMITS } from "../roomSettings/limits";

/**
 * The most agents in one room, with the moderator (`MAX_ROOM_AGENTS` in
 * `hub/validate.rs`, design-m5 13.2).
 */
export const MAX_AGENTS = 12;
/** The most agents of the agent step: the moderator is the twelfth. */
export const MAX_OTHER_AGENTS = MAX_AGENTS - 1;
/** The longest room name, in characters (`MAX_ROOM_NAME_CHARS`). */
export const MAX_ROOM_NAME_CHARS = 80;

/** The text under "Add agent" at the limit (design-m5 15.1). */
export const AGENT_LIMIT_TEXT = `A room has at most ${MAX_OTHER_AGENTS} agents and the moderator.`;

export type SettingKey = keyof RoomSettings;

/** The settings as the text of their fields. */
export type SettingsDraft = Record<SettingKey, string>;

export type AgentDraft = {
  /** A key for React. It is not sent to the core. */
  key: number;
  agent: NewAgent;
  /**
   * The fields that the user or a template set. Each other field follows the
   * defaults for new agents: also defaults that come after the wizard opened,
   * and the worktree when the check of the path finds a git repository.
   */
  chosen: ChosenFields;
};

/** The fields of an agent that the defaults for new agents fill (section 12). */
export type ChosenFields = {
  preset: boolean;
  policy: boolean;
  threshold: boolean;
  worktree: boolean;
};

export const NOTHING_CHOSEN: ChosenFields = {
  preset: false,
  policy: false,
  threshold: false,
  worktree: false,
};
export const ALL_CHOSEN: ChosenFields = {
  preset: true,
  policy: true,
  threshold: true,
  worktree: true,
};

/** The chosen fields after the change from `before` to `next`. */
export function chosenAfter(chosen: ChosenFields, before: NewAgent, next: NewAgent): ChosenFields {
  return {
    preset: chosen.preset || next.permissionPreset !== before.permissionPreset,
    policy: chosen.policy || next.contextPolicy !== before.contextPolicy,
    threshold: chosen.threshold || next.compactThreshold !== before.compactThreshold,
    worktree: chosen.worktree || next.worktree !== before.worktree,
  };
}

/**
 * The agent with `defaults` in each field that nobody chose. The worktree
 * changes only when `hasGit` is `true`.
 */
export function withNewDefaults(
  item: AgentDraft,
  defaults: AgentDefaults,
  hasGit: boolean,
): AgentDraft {
  const { agent, chosen } = item;
  return {
    ...item,
    agent: {
      ...agent,
      permissionPreset: chosen.preset ? agent.permissionPreset : defaults.permissionPreset,
      contextPolicy: chosen.policy ? agent.contextPolicy : null,
      compactThreshold: chosen.threshold ? agent.compactThreshold : defaults.compactThreshold,
      worktree: chosen.worktree || !hasGit ? agent.worktree : defaults.worktree,
    },
  };
}

/**
 * The moderator of the wizard (design-m5 13.3 and 15.1). Its policy and its
 * threshold stay `null` until the user sets them: `null` follows the
 * defaults for new agents, and Start sends the value of the defaults
 * (`moderatorForCreate`).
 */
export type ModeratorDraft = {
  value: NewModerator;
  /**
   * The provider, the model and the effort come from the user (Done in the
   * dialog) or from a template. Until then they follow the start values of
   * design-m5 14, also start values that change after the wizard opened (the
   * providers, the defaults, the model list).
   */
  fixed: boolean;
};

export type WizardDraft = {
  name: string;
  brief: string;
  repoPath: string;
  baseBranch: string | null;
  settings: SettingsDraft;
  agents: AgentDraft[];
  /** M5: the moderator of the room. A room is never created without it. */
  moderator: ModeratorDraft;
};

/** M5: the default name of the moderator (`DEFAULT_MODERATOR_NAME` of the core). */
export const DEFAULT_MODERATOR_NAME = "moderator";

/**
 * M5: the default prompt of the moderator (docs/design-m5.md, section 13.3):
 * the preset prompt of the role `moderator`, from its one copy.
 */
export const DEFAULT_MODERATOR_PROMPT = MODERATOR_PROMPT;

/**
 * The first free name of `moderator`, `moderator-2`, `moderator-3`, … among
 * `taken` (design-m5 13.4).
 */
export function firstFreeModeratorName(taken: readonly string[]): string {
  if (!taken.includes(DEFAULT_MODERATOR_NAME)) return DEFAULT_MODERATOR_NAME;
  for (let count = 2; ; count += 1) {
    const name = `${DEFAULT_MODERATOR_NAME}-${count}`;
    if (!taken.includes(name)) return name;
  }
}

/** The role default of `moderator` in the settings, or `undefined`. */
export function moderatorRole(defaults: AgentDefaults | undefined) {
  const roles = defaults?.roles;
  return roles !== undefined && Object.hasOwn(roles, MODERATOR_ROLE)
    ? roles[MODERATOR_ROLE]
    : undefined;
}

/**
 * The start moderator of a new room (design-m5 13.3 and 14): the first free
 * name, the provider of the start values, the default of the CLI (the model
 * list fills the model and the effort later) and the default prompt. With no
 * usable provider the provider is `""`: the step shows "Choose a provider."
 */
export function startModerator(
  providers: readonly ProviderStatus[],
  defaults: AgentDefaults | undefined,
  agentNames: readonly string[] = [],
): ModeratorDraft {
  return {
    value: {
      name: firstFreeModeratorName(agentNames),
      settings: {
        provider: moderatorStartProvider(providers, moderatorRole(defaults)),
        model: null,
        effort: null,
        about: MODERATOR_ABOUT,
        prompt: DEFAULT_MODERATOR_PROMPT,
        contextPolicy: null,
        compactThreshold: null,
      },
    },
    fixed: false,
  };
}

/**
 * The moderator as `create_room` gets it: the policy and the threshold of
 * the defaults where the draft has none. `None` would give the built-in
 * defaults of the core, not the defaults of the user (review of PR #413).
 */
export function moderatorForCreate(
  moderator: NewModerator,
  defaults: AgentDefaults | undefined,
): NewModerator {
  const values = defaults ?? BUILT_IN_DEFAULTS;
  return {
    ...moderator,
    settings: {
      ...moderator.settings,
      contextPolicy: moderator.settings.contextPolicy ?? values.moderatorPolicy,
      compactThreshold: moderator.settings.compactThreshold ?? values.compactThreshold,
    },
  };
}

/** The errors of the draft. An agent error has the key of its agent. */
export type DraftErrors = {
  name?: string;
  repoPath?: string;
  agents?: string;
  /** M5: the errors of the moderator step. */
  moderator?: { name?: string; provider?: string };
  /** M5: the prompts of the room are over the limit (design-m5 12.2). */
  prompts?: string;
  settings: Partial<Record<SettingKey, string>>;
  agent: Record<number, AgentErrors>;
};

export function settingsDraft(settings: RoomSettings): SettingsDraft {
  return {
    depthCap: String(settings.depthCap),
    turnsPerAgentPerHour: String(settings.turnsPerAgentPerHour),
    concurrentTurns: String(settings.concurrentTurns),
    turnBudget: settings.turnBudget === null ? "" : String(settings.turnBudget),
    duplicateWindowSecs: String(settings.duplicateWindowSecs),
    routingTimeoutSecs: String(settings.routingTimeoutSecs),
    moderatorTurnsPerHour: String(settings.moderatorTurnsPerHour),
    waitingPerAgent: String(settings.waitingPerAgent),
  };
}

/**
 * A new agent with the defaults for new agents (docs/design-m3.md, section
 * 12): the preset, the threshold, and the worktree toggle. The policy stays
 * `null` (the policy of the role): Start fills it with `withPolicy`. With no
 * defaults, the built-in defaults: never Full auto. The worktree is on only
 * when the default is on and `hasGit` is `true` (the room has a git
 * repository). Add agent of the members panel gives `repo?.isGit === true`.
 */
export function emptyAgent(
  provider = "",
  defaults: AgentDefaults = BUILT_IN_DEFAULTS,
  hasGit = false,
): NewAgent {
  return {
    name: "",
    role: "",
    provider,
    model: null,
    effort: null,
    about: "",
    prompt: "",
    isModerator: false,
    worktree: defaults.worktree && hasGit,
    permissionPreset: defaults.permissionPreset,
    contextPolicy: null,
    compactThreshold: defaults.compactThreshold,
  };
}

/**
 * An agent of a template with the threshold of the defaults where the
 * template has none. The policy stays `null` (Start fills the policy of the
 * defaults), and the preset of a template stays. M5: no agent is the
 * moderator (`get_template` gives a marked agent of an earlier version as
 * the moderator, design-m5 13.3).
 */
export function templateAgent(agent: NewAgent, defaults: AgentDefaults): NewAgent {
  return {
    ...agent,
    isModerator: false,
    compactThreshold: agent.compactThreshold ?? defaults.compactThreshold,
  };
}

export function emptyDraft(
  providers: readonly ProviderStatus[] = [],
  defaults?: AgentDefaults,
): WizardDraft {
  return {
    name: "",
    brief: "",
    repoPath: "",
    baseBranch: null,
    settings: settingsDraft(DEFAULT_ROOM_SETTINGS),
    agents: [],
    moderator: startModerator(providers, defaults),
  };
}

/**
 * Tells if a path is absolute. It accepts a POSIX path and a Windows path, so
 * that the check needs no change for a later Windows port.
 */
export function isAbsolutePath(path: string): boolean {
  return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path) || path.startsWith("\\\\");
}

function settingsOf(draft: SettingsDraft): RoomSettings {
  const budget = draft.turnBudget.trim();
  return {
    depthCap: Number(draft.depthCap.trim()),
    turnsPerAgentPerHour: Number(draft.turnsPerAgentPerHour.trim()),
    concurrentTurns: Number(draft.concurrentTurns.trim()),
    turnBudget: budget.length === 0 ? null : Number(budget),
    duplicateWindowSecs: Number(draft.duplicateWindowSecs.trim()),
    routingTimeoutSecs: Number(draft.routingTimeoutSecs.trim()),
    moderatorTurnsPerHour: Number(draft.moderatorTurnsPerHour.trim()),
    waitingPerAgent: Number(draft.waitingPerAgent.trim()),
  };
}

/** A model as the core gets it: `null`, never an empty text (design-m5 13.4). */
function modelOf(model: string | null): string | null {
  const text = model?.trim() ?? "";
  return text.length === 0 ? null : text;
}

/** The agent as the core gets it: the text fields trimmed, no empty model, never the moderator. */
export function agentOf(agent: NewAgent): NewAgent {
  return {
    name: agent.name.trim(),
    role: agent.role.trim(),
    provider: agent.provider,
    model: modelOf(agent.model),
    effort: agent.effort,
    about: trimAbout(agent.about),
    prompt: agent.prompt.trim(),
    isModerator: false,
    worktree: agent.worktree,
    permissionPreset: agent.permissionPreset,
    contextPolicy: agent.contextPolicy,
    compactThreshold: agent.compactThreshold,
  };
}

/** The moderator as the core gets it: the name and the prompt trimmed, no empty model. */
export function moderatorOf(moderator: NewModerator): NewModerator {
  return {
    name: moderator.name.trim(),
    settings: {
      ...moderator.settings,
      model: modelOf(moderator.settings.model),
      about: trimAbout(moderator.settings.about),
      prompt: moderator.settings.prompt.trim(),
    },
  };
}

/**
 * The names that an agent of the draft cannot have: the names of the other
 * agents, and (M5) the name of the moderator.
 */
export function otherNames(draft: WizardDraft, key: number | null): string[] {
  const names = draft.agents.filter((item) => item.key !== key).map((item) => item.agent.name);
  return [...names, draft.moderator.value.name];
}

/** The names that the moderator cannot have: the names of the agents. */
export function agentNames(draft: WizardDraft): string[] {
  return draft.agents.map((item) => item.agent.name);
}

/**
 * The bytes of the prompts of the room as the core counts them (design-m5
 * 12.2): each prompt trimmed, as Start sends it. `except`: the key of an
 * agent whose prompt the dialog counts itself; `"moderator"`: the moderator.
 */
export function promptBytes(
  draft: WizardDraft,
  except: number | "moderator" | null = null,
): number {
  const agents = draft.agents
    .filter((item) => item.key !== except)
    .reduce((sum, item) => sum + textBytes(item.agent.prompt.trim()), 0);
  return except === "moderator"
    ? agents
    : agents + textBytes(draft.moderator.value.settings.prompt.trim());
}

/** The error of the size of the prompts of the room, or `null` (design-m5 15.1). */
export function promptsError(bytes: number): string | null {
  return bytes > ROOM_PROMPT_LIMIT_BYTES
    ? `The prompts of the room have ${kbText(bytes)} KB. The limit is ${ROOM_PROMPT_LIMIT_KB} KB.`
    : null;
}

/** The error of the provider of the moderator (design-m5 15.1). */
export const MODERATOR_PROVIDER_ERROR = "Choose a provider for the moderator.";

/** The errors of the moderator, or `undefined`. */
export function moderatorErrorsOf(
  draft: WizardDraft,
  providers: readonly ProviderStatus[],
): DraftErrors["moderator"] {
  const { value } = draft.moderator;
  const errors: NonNullable<DraftErrors["moderator"]> = {};
  // A clash with the name of an agent shows at the agent (`otherNames`).
  const name = agentNameError(value.name);
  if (name !== null) errors.name = name;
  if (providerError(value.settings.provider, providers) !== null) {
    errors.provider = MODERATOR_PROVIDER_ERROR;
  }
  return Object.keys(errors).length > 0 ? errors : undefined;
}

/** Tells if the draft errors have an error. */
export function draftHasErrors(errors: DraftErrors): boolean {
  return (
    errors.name !== undefined ||
    errors.repoPath !== undefined ||
    errors.agents !== undefined ||
    errors.moderator !== undefined ||
    errors.prompts !== undefined ||
    Object.keys(errors.settings).length > 0 ||
    Object.keys(errors.agent).length > 0
  );
}

/**
 * Checks the draft. `forTemplate`: the room name may be empty, because a
 * template keeps the name only as a suggestion (docs/design-m2.md, section 10).
 * The rules of the moderator, the agent count and the prompt limit apply to
 * a template too: `save_template` refuses a spec with a moderator that breaks
 * them (design-m5 13.4, "As built"). Returns the `NewRoom` when there is no
 * error.
 */
export function checkDraft(
  draft: WizardDraft,
  providers: readonly ProviderStatus[],
  repo: RepoInfo | null,
  forTemplate = false,
): { errors: DraftErrors; spec: NewRoom | null } {
  const errors: DraftErrors = { settings: {}, agent: {} };
  const name = draft.name.trim();
  const repoPath = draft.repoPath.trim();

  if (name.length === 0) {
    if (!forTemplate) errors.name = "Enter a room name.";
  } else if ([...name].length > MAX_ROOM_NAME_CHARS) {
    errors.name = `Use at most ${MAX_ROOM_NAME_CHARS} characters.`;
  }
  if (repoPath.length === 0) {
    errors.repoPath = "Enter the path of the repository.";
  } else if (!isAbsolutePath(repoPath)) {
    errors.repoPath = "Enter an absolute path, for example /path/to/repository.";
  }

  const moderator = moderatorErrorsOf(draft, providers);
  if (moderator !== undefined) errors.moderator = moderator;

  if (draft.agents.length === 0) {
    errors.agents = "Add one agent or more.";
  } else if (draft.agents.length > MAX_OTHER_AGENTS) {
    errors.agents = `${AGENT_LIMIT_TEXT} Remove ${draft.agents.length - MAX_OTHER_AGENTS}.`;
  }

  for (const item of draft.agents) {
    const found = agentErrors(item.agent, providers, repo, otherNames(draft, item.key));
    if (hasErrors(found)) {
      errors.agent[item.key] = found;
    }
  }

  const prompts = promptsError(promptBytes(draft));
  if (prompts !== null) errors.prompts = prompts;

  for (const field of ROOM_SETTING_FIELDS) {
    const error = settingError(
      draft.settings[field.key],
      SETTINGS_LIMITS[field.key],
      field.key === "turnBudget",
    );
    if (error !== null) {
      errors.settings[field.key] = error;
    }
  }

  if (draftHasErrors(errors)) {
    return { errors, spec: null };
  }
  return {
    errors,
    spec: {
      name,
      brief: draft.brief.trim(),
      repoPath,
      baseBranch: draft.baseBranch,
      settings: settingsOf(draft.settings),
      agents: draft.agents.map((item) => agentOf(item.agent)),
      moderator: moderatorOf(draft.moderator.value),
    },
  };
}

/** The texts of each error, in the order of the form. */
export function errorList(draft: WizardDraft, errors: DraftErrors): string[] {
  const list: string[] = [];
  if (errors.name !== undefined) list.push(`Room name: ${errors.name}`);
  if (errors.repoPath !== undefined) list.push(`Repository path: ${errors.repoPath}`);
  if (errors.moderator?.name !== undefined) list.push(`Moderator: ${errors.moderator.name}`);
  if (errors.moderator?.provider !== undefined) list.push(errors.moderator.provider);
  if (errors.agents !== undefined) list.push(`Agents: ${errors.agents}`);
  draft.agents.forEach((item, index) => {
    const found = errors.agent[item.key];
    if (found === undefined) return;
    const label = `Agent ${index + 1}`;
    for (const text of [found.name, found.provider, found.worktree, found.threshold]) {
      if (text !== undefined) list.push(`${label}: ${text}`);
    }
  });
  if (errors.prompts !== undefined) list.push(errors.prompts);
  for (const field of ROOM_SETTING_FIELDS) {
    const text = errors.settings[field.key];
    if (text !== undefined) list.push(`${field.label}: ${text}`);
  }
  return list;
}
