// The checks of the agent form (PRD 11.6; docs/design-m2.md, section 10).
// The core does the same checks and is the authority
// (`hub/validate.rs`). These checks only give the user a fast answer at the
// field.

import type { Effort } from "../../bindings/Effort";
import type { NewAgent } from "../../bindings/NewAgent";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import { thresholdError } from "../members/agentSettings";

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

/**
 * The longest description of an agent, in characters (`MAX_ABOUT_CHARS` in
 * `src-tauri/src/hub/validate.rs`, issue #428).
 */
export const MAX_ABOUT_CHARS = 300;

/** The label of the description field (issue #428). */
export const ABOUT_LABEL = "About this agent";

/** The hint under the description field (issue #428). */
export const ABOUT_HINT =
  "The other agents see this text. Write what this agent does, in one to three sentences.";

/**
 * The note under the description field in an Edit (review of PR #430): the
 * description is for the other agents, so it applies at their next turn.
 */
export const ABOUT_NEXT_TURN = "The other agents get it at their next turn.";

/** The fields of the agent form that can have an error. */
export type AgentField = "name" | "provider" | "worktree" | "threshold" | "about";

export type AgentErrors = Partial<Record<AgentField, string>>;

/**
 * Returns the error of an agent name, or `null`. `taken` holds the names
 * that the agent cannot have: the other agents of the wizard, or each member
 * of the room for Add agent (a removed name stays taken, decision 11).
 */
export function agentNameError(name: string, taken: readonly string[] = []): string | null {
  if (name.length === 0) {
    return "Enter a name.";
  }
  if (!NAME_PATTERN.test(name)) {
    return `Use 1 to ${MAX_NAME_LEN} lowercase letters, digits and hyphens.`;
  }
  if (name === ALL_MEMBERS || name === HUMAN_MEMBER_NAME) {
    return `The name "${name}" is reserved.`;
  }
  if (taken.includes(name)) {
    return `Another agent has the name "${name}".`;
  }
  return null;
}

/** Returns the error of the provider of an agent, or `null`. */
export function providerError(
  provider: string,
  providers: readonly ProviderStatus[],
): string | null {
  const status = providers.find((item) => item.id === provider);
  if (status === undefined) {
    return "Choose a provider.";
  }
  if (!status.usable) {
    return `${status.displayName} is not usable.`;
  }
  return null;
}

/** The count of characters of a text, as the core counts them (code points). */
export function charCount(text: string): number {
  return [...text].length;
}

/**
 * The white space at the ends of a description that the core removes: the
 * `White_Space` set of Unicode, which `str::trim` of Rust uses. It differs
 * from `String.prototype.trim` (U+0085 is in it, U+FEFF is not).
 */
const ABOUT_EDGE_SPACE =
  /^[\t\n\v\f\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+|[\t\n\v\f\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+$/g;

/**
 * The description that the core stores (`stored_about` in
 * `src-tauri/src/hub/validate.rs`, issue #428): the text with no white space
 * at its ends. The form sends it, and the limit counts it.
 */
export function trimAbout(about: string): string {
  return about.replace(ABOUT_EDGE_SPACE, "");
}

/**
 * Returns the error of the description of an agent, or `null`. The core
 * refuses a longer text and never cuts it. The count is of the trimmed text,
 * as the core counts it.
 */
export function aboutError(about: string): string | null {
  const count = charCount(trimAbout(about));
  return count > MAX_ABOUT_CHARS
    ? `The text has ${count} characters. The limit is ${MAX_ABOUT_CHARS}.`
    : null;
}

/**
 * Returns the error of the worktree toggle, or `null`. With a missing folder
 * the path is the error, not the worktree: the toggle keeps its value until
 * the user corrects the path.
 */
export function worktreeError(worktree: boolean, repo: RepoInfo | null): string | null {
  if (!worktree || repo?.isGit === true || repo?.missing === true) {
    return null;
  }
  return repo === null
    ? "Check the repository path, or turn off the worktree."
    : "The repository path is not a git repository. Turn off the worktree.";
}

/** Checks an agent. An empty object means no error. */
export function agentErrors(
  agent: NewAgent,
  providers: readonly ProviderStatus[],
  repo: RepoInfo | null,
  taken: readonly string[] = [],
): AgentErrors {
  const errors: AgentErrors = {};
  const name = agentNameError(agent.name, taken);
  if (name !== null) errors.name = name;
  const provider = providerError(agent.provider, providers);
  if (provider !== null) errors.provider = provider;
  const worktree = worktreeError(agent.worktree, repo);
  if (worktree !== null) errors.worktree = worktree;
  const threshold = thresholdError(agent.compactThreshold);
  if (threshold !== null) errors.threshold = threshold;
  const about = aboutError(agent.about);
  if (about !== null) errors.about = about;
  return errors;
}

/**
 * Checks an agent in the Edit dialog. The name, the provider and the worktree
 * cannot change there, so only the threshold and the description are
 * checked.
 */
export function editErrors(agent: NewAgent): AgentErrors {
  const errors: AgentErrors = {};
  const threshold = thresholdError(agent.compactThreshold);
  if (threshold !== null) errors.threshold = threshold;
  const about = aboutError(agent.about);
  if (about !== null) errors.about = about;
  return errors;
}

/** Tells if the errors object has an error. */
export function hasErrors(errors: AgentErrors): boolean {
  return Object.keys(errors).length > 0;
}
