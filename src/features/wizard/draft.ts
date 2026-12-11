// The draft of the New room wizard and its checks (PRD F1; docs/design-m2.md,
// section 10). The core does the same checks (`hub/validate.rs`) and is the
// authority. These checks only give the user a fast answer at the field.

import type { NewAgent } from "../../bindings/NewAgent";
import type { NewRoom } from "../../bindings/NewRoom";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoomSettings } from "../../bindings/RoomSettings";
import type { SettingRange } from "../../bindings/SettingRange";
import { type AgentErrors, agentErrors, hasErrors } from "../agentForm/validate";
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
};

export type WizardDraft = {
  name: string;
  brief: string;
  repoPath: string;
  baseBranch: string | null;
  settings: SettingsDraft;
  agents: AgentDraft[];
};

/** The errors of the draft. An agent error has the key of its agent. */
export type DraftErrors = {
  name?: string;
  repoPath?: string;
  agents?: string;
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
  };
}

export function emptyAgent(provider = ""): NewAgent {
  return {
    name: "",
    role: "",
    provider,
    model: null,
    effort: null,
    prompt: "",
    isModerator: false,
    worktree: false,
    // M3: the interim rule of M1 and M2 stays until the approvals tray
    // (docs/design-m3.md, section 7.1). Issue #283 sets the defaults.
    permissionPreset: "full_auto",
    contextPolicy: null,
    compactThreshold: null,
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

/** The names of the other agents of the draft. */
export function otherNames(draft: WizardDraft, key: number): string[] {
  return draft.agents.filter((item) => item.key !== key).map((item) => item.agent.name);
}

/** Tells if the draft errors have an error. */
export function draftHasErrors(errors: DraftErrors): boolean {
  return (
    errors.name !== undefined ||
    errors.repoPath !== undefined ||
    errors.agents !== undefined ||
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
    },
  };
}

/** The texts of each error, in the order of the form. */
export function errorList(draft: WizardDraft, errors: DraftErrors): string[] {
  const list: string[] = [];
  if (errors.name !== undefined) list.push(`Room name: ${errors.name}`);
  if (errors.repoPath !== undefined) list.push(`Repository path: ${errors.repoPath}`);
  if (errors.agents !== undefined) list.push(`Agents: ${errors.agents}`);
  draft.agents.forEach((item, index) => {
    const found = errors.agent[item.key];
    if (found === undefined) return;
    const label = `Agent ${index + 1}`;
    for (const text of [found.name, found.provider, found.worktree]) {
      if (text !== undefined) list.push(`${label}: ${text}`);
    }
  });
  for (const field of SETTING_FIELDS) {
    const text = errors.settings[field.key];
    if (text !== undefined) list.push(`${field.label}: ${text}`);
  }
  return list;
}
