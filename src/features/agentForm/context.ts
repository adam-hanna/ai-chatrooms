// The permission preset and the context fields of the agent form, and the
// defaults for new agents (PRD 6.4, 8.5, 11.8; docs/design-m3.md, sections
// 3.2, 7.1, 8.7 and 12). The core does the same checks and is the authority.
// The values mirror src-tauri/src/model/settings.rs and context.rs. A test
// reads those files and compares.

import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { ContextPolicy } from "../../bindings/ContextPolicy";
import type { MemberView } from "../../bindings/MemberView";
import type { NewAgent } from "../../bindings/NewAgent";
import type { PermissionPreset } from "../../bindings/PermissionPreset";

/** The range of the compaction threshold, in percent (`COMPACT_THRESHOLD_RANGE`). */
export const COMPACT_THRESHOLD_MIN = 50;
export const COMPACT_THRESHOLD_MAX = 95;

/**
 * `AgentDefaults::default` of the core. The UI uses it only before the first
 * read of `get_agent_defaults`, or when that read failed.
 */
export const BUILT_IN_DEFAULTS: AgentDefaults = {
  permissionPreset: "edit_worktree",
  workerPolicy: "compact",
  moderatorPolicy: "restart",
  compactThreshold: 75,
  worktree: true,
};

/**
 * The label of each preset (PRD 6.4), in the order of the select. The type
 * fails to compile when `PermissionPreset` gets a value that this list does
 * not have.
 */
export const PRESET_LABELS: Record<PermissionPreset, string> = {
  ask: "Ask",
  edit_worktree: "Edit in worktree",
  full_auto: "Full auto",
};
export const PRESETS = Object.keys(PRESET_LABELS) as PermissionPreset[];

/** The label and the meaning of each context policy (PRD 8.5). */
export const POLICY_TEXT: Record<ContextPolicy, { label: string; hint: string }> = {
  compact: {
    label: "Compact",
    hint: "At the threshold, the CLI writes a summary of the context and goes on in the same session.",
  },
  restart: {
    label: "Restart with handoff",
    hint: "At the threshold, the agent writes a handoff note, and a new session starts with that note.",
  },
  manual: {
    label: "Manual",
    hint: "The app does nothing at the threshold. You compact or restart the agent yourself.",
  },
};
export const POLICIES = Object.keys(POLICY_TEXT) as ContextPolicy[];

/** The policy of a new agent: the moderator policy for the moderator (section 12). */
export function policyFor(isModerator: boolean, defaults: AgentDefaults): ContextPolicy {
  return isModerator ? defaults.moderatorPolicy : defaults.workerPolicy;
}

/**
 * The agent with the moderator flag `isModerator`. A policy that is the
 * default of the old role becomes the default of the new role. A policy that
 * the user chose stays.
 */
export function withModerator(
  agent: NewAgent,
  isModerator: boolean,
  defaults: AgentDefaults,
): NewAgent {
  const old = agent.contextPolicy ?? policyFor(agent.isModerator, defaults);
  const contextPolicy =
    old === policyFor(agent.isModerator, defaults) ? policyFor(isModerator, defaults) : old;
  return { ...agent, isModerator, contextPolicy };
}

/** Returns the error of a compaction threshold, or `null`. */
export function thresholdError(threshold: number): string | null {
  if (
    !Number.isInteger(threshold) ||
    threshold < COMPACT_THRESHOLD_MIN ||
    threshold > COMPACT_THRESHOLD_MAX
  ) {
    return `Enter a whole number from ${COMPACT_THRESHOLD_MIN} to ${COMPACT_THRESHOLD_MAX}.`;
  }
  return null;
}

/**
 * The agent that the Edit dialog starts with (PRD 11.6). The name and the
 * provider are read-only in edit mode. The fields that `AgentSettings` does
 * not have only show the member.
 *
 * `prompt` is the current prompt of the member. `MemberView` does not carry
 * it, and `edit_member` replaces each setting, so the caller must give it.
 */
export function agentOfMember(member: MemberView, prompt: string): NewAgent {
  return {
    name: member.name,
    role: member.role,
    provider: member.provider ?? "",
    model: member.model,
    effort: member.effort,
    prompt,
    isModerator: member.isModerator,
    worktree: member.worktreePath !== null,
    permissionPreset: member.permissionPreset ?? "full_auto",
    contextPolicy: member.contextPolicy,
    compactThreshold: member.compactThreshold,
  };
}

/**
 * The settings of `edit_member` from the form of the Edit dialog
 * (`docs/design-m3.md`, section 10.1): the text fields trimmed, no empty
 * model, and the policy and the threshold of the defaults when they are not
 * set.
 */
export function settingsOf(agent: NewAgent, defaults: AgentDefaults): AgentSettings {
  const model = agent.model?.trim() ?? "";
  return {
    role: agent.role.trim(),
    prompt: agent.prompt.trim(),
    model: model.length === 0 ? null : model,
    effort: agent.effort,
    permissionPreset: agent.permissionPreset,
    contextPolicy: agent.contextPolicy ?? policyFor(agent.isModerator, defaults),
    compactThreshold: agent.compactThreshold ?? defaults.compactThreshold,
  };
}
