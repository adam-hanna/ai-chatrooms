// The draft of the New room wizard and its checks (PRD F1; docs/design-m2.md,
// section 10). The core does the same checks (`hub/validate.rs`) and is the
// authority. These checks only give the user a fast answer at the field.

import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewModerator } from "../../bindings/NewModerator";
import type { NewRoom } from "../../bindings/NewRoom";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoomSettings } from "../../bindings/RoomSettings";
import type { SettingRange } from "../../bindings/SettingRange";
import { policyFor } from "../agentForm/context";
import { MODERATOR_PROMPT } from "../agentForm/rolePresets";
import {
  type AgentErrors,
  agentErrors,
  agentNameError,
  hasErrors,
  providerError,
} from "../agentForm/validate";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { DEFAULT_ROOM_SETTINGS, SETTINGS_LIMITS } from "../roomSettings/limits";

/** The most agents in one room (`MAX_AGENTS` in `hub/validate.rs`, decision 12). */
export const MAX_AGENTS = 12;
/** The longest room name, in characters (`MAX_ROOM_NAME_CHARS`). */
export const MAX_ROOM_NAME_CHARS = 80;

export type SettingKey = keyof RoomSettings;

/** The settings in the order of the form, with their labels. */
export const SETTING_FIELDS: readonly { key: SettingKey; label: string; hint: string }[] = [
  {
    key: "depthCap",
    label: "Depth cap",
    hint: "A message deeper than this in a chain of replies waits for you.",
  },
  {
    key: "turnsPerAgentPerHour",
    label: "Turns for each agent in one hour",
    hint: "An agent over this count waits.",
  },
  {
    key: "concurrentTurns",
    label: "Concurrent turns",
    hint: "The most agents that work at the same time.",
  },
  {
    key: "turnBudget",
    label: "Turn budget",
    hint: "The room pauses after this count of turns. Empty: no budget.",
  },
  {
    key: "duplicateWindowSecs",
    label: "Duplicate window (seconds)",
    hint: "The same message in this time is refused. 0: no check.",
  },
  {
    key: "routingTimeoutSecs",
    label: "Routing timeout (seconds)",
    hint: "A message that the moderator does not decide in this time goes to you.",
  },
];

/** The settings as the text of their fields. */
export type SettingsDraft = Record<SettingKey, string>;

export type AgentDraft = {
  /** A key for React. It is not sent to the core. */
  key: number;
  agent: NewAgent;
  /** The form of the agent shows. */
  open: boolean;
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

/**
 * The chosen fields after the change from `before` to `next`. A policy that
 * changes with the moderator flag to the default of the new role is not a
 * choice (`withModerator`).
 */
export function chosenAfter(
  chosen: ChosenFields,
  before: NewAgent,
  next: NewAgent,
  defaults: AgentDefaults,
): ChosenFields {
  const policyChanged = next.contextPolicy !== before.contextPolicy;
  const byRole =
    next.isModerator !== before.isModerator &&
    next.contextPolicy === policyFor(next.isModerator, defaults);
  return {
    preset: chosen.preset || next.permissionPreset !== before.permissionPreset,
    policy: chosen.policy || (policyChanged && !byRole),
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

export type WizardDraft = {
  name: string;
  brief: string;
  repoPath: string;
  baseBranch: string | null;
  settings: SettingsDraft;
  agents: AgentDraft[];
  /**
   * M5: the moderator of a template. `null` or absent: the room gets the
   * default moderator (`defaultModerator`). The wizard has no moderator step
   * yet (docs/design-m5.md, section 15.1).
   */
  moderator?: NewModerator | null;
};

/** M5: the default name of the moderator (`DEFAULT_MODERATOR_NAME` of the core). */
export const DEFAULT_MODERATOR_NAME = "moderator";

/**
 * M5: the default prompt of the moderator (docs/design-m5.md, section 13.3):
 * the preset prompt of the role `moderator`, from its one copy.
 */
export const DEFAULT_MODERATOR_PROMPT = MODERATOR_PROMPT;

/**
 * M5 (docs/design-m5.md, section 13.3): the moderator of a new room until the
 * wizard has its moderator step. The name `moderator`, the first usable
 * provider and the default prompt. `null` when no provider is usable: then
 * no agent is valid either.
 */
export function defaultModerator(providers: readonly ProviderStatus[]): NewModerator | null {
  const provider = providers.find((status) => status.usable);
  if (provider === undefined) return null;
  return {
    name: DEFAULT_MODERATOR_NAME,
    settings: {
      provider: provider.id,
      model: null,
      effort: null,
      prompt: DEFAULT_MODERATOR_PROMPT,
      contextPolicy: null,
      compactThreshold: null,
    },
  };
}

/**
 * M5: the moderator that the room of the draft gets: the moderator of the
 * template, else the default moderator. `null` for a draft of an earlier
 * version with a marked agent (that agent is the moderator), or when no
 * provider is usable.
 */
export function moderatorOf(
  draft: WizardDraft,
  providers: readonly ProviderStatus[],
): NewModerator | null {
  if (draft.moderator !== undefined && draft.moderator !== null) return draft.moderator;
  if (draft.agents.some((item) => item.agent.isModerator)) return null;
  return defaultModerator(providers);
}

/**
 * M5: the name of the moderator of the draft, or `null`. It does not need a
 * usable provider: an agent cannot have this name in any case.
 */
export function moderatorName(draft: WizardDraft): string | null {
  if (draft.moderator !== undefined && draft.moderator !== null) return draft.moderator.name;
  if (draft.agents.some((item) => item.agent.isModerator)) return null;
  return DEFAULT_MODERATOR_NAME;
}

/** The errors of the draft. An agent error has the key of its agent. */
export type DraftErrors = {
  name?: string;
  repoPath?: string;
  agents?: string;
  /** M5: an error of the moderator of a template (its name or provider). */
  moderator?: string;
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
    // M5: no field shows them yet (issues 3.3 and 4.2). The draft keeps the
    // values.
    moderatorTurnsPerHour: String(settings.moderatorTurnsPerHour),
    waitingPerAgent: String(settings.waitingPerAgent),
  };
}

/**
 * A new agent with the defaults for new agents (docs/design-m3.md, section
 * 12): the preset, the threshold, and the worktree toggle. The policy stays
 * `null` (the policy of the role): the form shows the default of the role,
 * and `withPolicy` fills it at the submit, because it follows the moderator
 * toggle. With no defaults, the built-in defaults: never Full auto. The worktree is on only when the
 * default is on and `hasGit` is `true` (the room has a git repository). The
 * wizard gives `true` and turns the worktree off when the check of the path
 * finds no repository. Add agent gives `repo?.isGit === true`.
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
    prompt: "",
    isModerator: false,
    worktree: defaults.worktree && hasGit,
    permissionPreset: defaults.permissionPreset,
    contextPolicy: null,
    compactThreshold: defaults.compactThreshold,
  };
}

/**
 * An agent of a template with the defaults where the template has no value:
 * the policy of its role and the threshold. The preset of a template stays.
 */
export function templateAgent(agent: NewAgent, defaults: AgentDefaults): NewAgent {
  return {
    ...agent,
    contextPolicy: agent.contextPolicy ?? policyFor(agent.isModerator, defaults),
    compactThreshold: agent.compactThreshold ?? defaults.compactThreshold,
  };
}

export function emptyDraft(): WizardDraft {
  return {
    name: "",
    brief: "",
    repoPath: "",
    baseBranch: null,
    settings: settingsDraft(DEFAULT_ROOM_SETTINGS),
    agents: [],
    moderator: null,
  };
}

/**
 * Tells if a path is absolute. It accepts a POSIX path and a Windows path, so
 * that the check needs no change for a later Windows port.
 */
export function isAbsolutePath(path: string): boolean {
  return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path) || path.startsWith("\\\\");
}

function settingError(text: string, range: SettingRange, optional: boolean): string | null {
  const trimmed = text.trim();
  if (trimmed.length === 0) {
    return optional ? null : "Enter a number.";
  }
  const value = Number(trimmed);
  if (!Number.isInteger(value) || value < range.min || value > range.max) {
    return `Enter a whole number from ${range.min} to ${range.max}.`;
  }
  return null;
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

/** The agent as the core gets it: the text fields trimmed, no empty model. */
function agentOf(agent: NewAgent): NewAgent {
  const model = agent.model?.trim() ?? "";
  return {
    name: agent.name.trim(),
    role: agent.role.trim(),
    provider: agent.provider,
    model: model.length === 0 ? null : model,
    effort: agent.effort,
    prompt: agent.prompt.trim(),
    isModerator: agent.isModerator,
    worktree: agent.worktree,
    permissionPreset: agent.permissionPreset,
    contextPolicy: agent.contextPolicy,
    compactThreshold: agent.compactThreshold,
  };
}

/**
 * The names that an agent of the draft cannot have: the names of the other
 * agents, and (M5) the name of the moderator of the room.
 */
export function otherNames(draft: WizardDraft, key: number): string[] {
  const names = draft.agents.filter((item) => item.key !== key).map((item) => item.agent.name);
  const moderator = moderatorName(draft);
  return moderator === null ? names : [...names, moderator];
}

/** Tells if the draft errors have an error. */
export function draftHasErrors(errors: DraftErrors): boolean {
  return (
    errors.name !== undefined ||
    errors.repoPath !== undefined ||
    errors.agents !== undefined ||
    errors.moderator !== undefined ||
    Object.keys(errors.settings).length > 0 ||
    Object.keys(errors.agent).length > 0
  );
}

/**
 * Checks the draft. `forTemplate`: the room name may be empty, because a
 * template keeps the name only as a suggestion (docs/design-m2.md, section 10).
 * Returns the `NewRoom` when there is no error.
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

  if (draft.agents.length === 0) {
    errors.agents = "Add one agent or more.";
  } else if (draft.agents.length > MAX_AGENTS) {
    errors.agents = `A room has at most ${MAX_AGENTS} agents. Remove ${draft.agents.length - MAX_AGENTS}.`;
  } else if (draft.agents.filter((item) => item.agent.isModerator).length > 1) {
    errors.agents = "Only one agent can be the moderator.";
  }

  for (const item of draft.agents) {
    const found = agentErrors(item.agent, providers, repo, otherNames(draft, item.key));
    if (hasErrors(found)) {
      errors.agent[item.key] = found;
    }
  }

  // M5: the moderator of a template, by the checks of the core
  // (`check_new_moderator`). An agent with the name of the moderator has the
  // error at its own row (`otherNames`).
  const moderator = moderatorOf(draft, providers);
  if (draft.moderator !== undefined && draft.moderator !== null) {
    const found = draft.agents.some((item) => item.agent.isModerator)
      ? "The room has a moderator. Remove the moderator mark of the agent."
      : (agentNameError(draft.moderator.name) ??
        providerError(draft.moderator.settings.provider, providers));
    if (found !== null) errors.moderator = found;
  }

  for (const field of SETTING_FIELDS) {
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
      // M5 (docs/design-m5.md, section 13.3): the moderator of the template,
      // else the default moderator. A spec of an earlier version with a
      // marked agent keeps that agent as its one moderator.
      moderator,
    },
  };
}

/** The texts of each error, in the order of the form. */
export function errorList(draft: WizardDraft, errors: DraftErrors): string[] {
  const list: string[] = [];
  if (errors.name !== undefined) list.push(`Room name: ${errors.name}`);
  if (errors.repoPath !== undefined) list.push(`Repository path: ${errors.repoPath}`);
  if (errors.agents !== undefined) list.push(`Agents: ${errors.agents}`);
  if (errors.moderator !== undefined) list.push(`Moderator: ${errors.moderator}`);
  draft.agents.forEach((item, index) => {
    const found = errors.agent[item.key];
    if (found === undefined) return;
    const label = `Agent ${index + 1}`;
    for (const text of [found.name, found.provider, found.worktree, found.threshold]) {
      if (text !== undefined) list.push(`${label}: ${text}`);
    }
  });
  for (const field of SETTING_FIELDS) {
    const text = errors.settings[field.key];
    if (text !== undefined) list.push(`${field.label}: ${text}`);
  }
  return list;
}
