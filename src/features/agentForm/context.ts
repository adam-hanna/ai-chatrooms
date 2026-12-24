// The permission preset and the context fields of the agent form, and the
// defaults for new agents (PRD 6.4, 8.5, 11.8; docs/design-m3.md, sections
// 3.2, 7.1, 8.7 and 12). The core does the same checks and is the authority.
// The defaults, the threshold range and the helpers between a member and the
// form are in ../members/agentSettings.ts (one source). A test reads the Rust
// files and compares.

import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ContextPolicy } from "../../bindings/ContextPolicy";
import type { NewAgent } from "../../bindings/NewAgent";
import type { PermissionPreset } from "../../bindings/PermissionPreset";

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
    // #459 (docs/design-agent-view.md, section 6.5): the moderator compacts
    // and restarts an agent on each policy.
    hint: "The app does nothing at the threshold. You or the moderator compact or restart the agent.",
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
  // `null`: the policy of the role, which follows the flag by itself.
  if (agent.contextPolicy === null) return { ...agent, isModerator };
  const old = agent.contextPolicy;
  const contextPolicy =
    old === policyFor(agent.isModerator, defaults) ? policyFor(isModerator, defaults) : old;
  return { ...agent, isModerator, contextPolicy };
}
