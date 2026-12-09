// The checks of the setup form. The core does the same checks and is the
// authority. These checks only give the user a fast answer at the field.

import type { Effort } from "../../bindings/Effort";
import type { NewRoom } from "../../bindings/NewRoom";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";

/** The longest member name (`MAX_NAME_LEN` in `src-tauri/src/model/mod.rs`). */
export const MAX_NAME_LEN = 24;
/** The member name of the human (`HUMAN_MEMBER_NAME`). */
export const HUMAN_MEMBER_NAME = "human";
/** The reserved name for each agent (`ALL_MEMBERS`). */
export const ALL_MEMBERS = "all";

const NAME_PATTERN = new RegExp(`^[a-z0-9-]{1,${MAX_NAME_LEN}}$`);

/**
 * The label of each effort level (PRD 6.3), in order. The type fails to
 * compile when `Effort` gets a level that this list does not have.
 */
export const EFFORT_LABELS: Record<Effort, string> = {
  low: "Low",
  medium: "Medium",
  high: "High",
  max: "Max",
};
export const EFFORTS = Object.keys(EFFORT_LABELS) as Effort[];

export type AgentDraft = {
  /** A key for React. It is not sent to the core. */
  key: number;
  name: string;
  role: string;
  provider: string;
  model: string;
  effort: Effort | "";
  prompt: string;
};

export type RoomDraft = {
  name: string;
  brief: string;
  repoPath: string;
  agents: AgentDraft[];
};

/** The field of an error. An agent field holds the `key` of its agent. */
export type Field =
  | { kind: "roomName" }
  | { kind: "repoPath" }
  | { kind: "agents" }
  | { kind: "agentName"; key: number }
  | { kind: "agentProvider"; key: number };

/** An error of the form. Its text comes from this file, not from the core. */
export type FieldError = { field: Field; text: string };

/**
 * Tells if a path is absolute. It accepts a POSIX path and a Windows path, so
 * that the check needs no change for a later Windows port.
 */
export function isAbsolutePath(path: string): boolean {
  return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path) || path.startsWith("\\\\");
}

/** Returns the error of an agent name, or `null`. */
export function agentNameError(name: string): string | null {
  if (name.length === 0) {
    return "Enter a name.";
  }
  if (!NAME_PATTERN.test(name)) {
    return `Use 1 to ${MAX_NAME_LEN} lowercase letters, digits and hyphens.`;
  }
  if (name === ALL_MEMBERS || name === HUMAN_MEMBER_NAME) {
    return `The name "${name}" is reserved.`;
  }
  return null;
}

/**
 * Checks the draft. Returns the errors in the order of the fields in the form,
 * and the `NewRoom` when there is no error.
 */
export function validate(
  draft: RoomDraft,
  providers: ProviderStatus[],
): { errors: FieldError[]; spec: NewRoom | null } {
  const errors: FieldError[] = [];
  const name = draft.name.trim();
  const repoPath = draft.repoPath.trim();

  if (name.length === 0) {
    errors.push({ field: { kind: "roomName" }, text: "Enter a room name." });
  }
  if (repoPath.length === 0) {
    errors.push({ field: { kind: "repoPath" }, text: "Enter the path of the repository." });
  } else if (!isAbsolutePath(repoPath)) {
    errors.push({
      field: { kind: "repoPath" },
      text: "Enter an absolute path, for example /path/to/repository.",
    });
  }
  if (draft.agents.length === 0) {
    errors.push({ field: { kind: "agents" }, text: "Add one agent or more." });
  }

  const seen = new Set<string>();
  for (const agent of draft.agents) {
    const agentName = agent.name.trim();
    const nameError = agentNameError(agentName);
    if (nameError !== null) {
      errors.push({ field: { kind: "agentName", key: agent.key }, text: nameError });
    } else if (seen.has(agentName)) {
      errors.push({
        field: { kind: "agentName", key: agent.key },
        text: `Another agent has the name "${agentName}".`,
      });
    }
    seen.add(agentName);

    const provider = providers.find((status) => status.id === agent.provider);
    if (provider === undefined) {
      errors.push({
        field: { kind: "agentProvider", key: agent.key },
        text: "Choose a provider.",
      });
    } else if (!provider.usable) {
      errors.push({
        field: { kind: "agentProvider", key: agent.key },
        text: `${provider.displayName} is not usable.`,
      });
    }
  }

  if (errors.length > 0) {
    return { errors, spec: null };
  }
  return {
    errors,
    spec: {
      name,
      brief: draft.brief.trim(),
      repoPath,
      agents: draft.agents.map((agent) => {
        const model = agent.model.trim();
        return {
          name: agent.name.trim(),
          role: agent.role.trim(),
          provider: agent.provider,
          model: model.length === 0 ? null : model,
          effort: agent.effort === "" ? null : agent.effort,
          prompt: agent.prompt.trim(),
          // M2 adds them. The wizard of M2 replaces this form.
          isModerator: false,
          worktree: false,
        };
      }),
      baseBranch: null,
      settings: DEFAULT_ROOM_SETTINGS,
    },
  };
}

/** Tells if two fields are the same field. */
export function sameField(a: Field, b: Field): boolean {
  if (a.kind !== b.kind) {
    return false;
  }
  const keyA = "key" in a ? a.key : null;
  const keyB = "key" in b ? b.key : null;
  return keyA === keyB;
}
