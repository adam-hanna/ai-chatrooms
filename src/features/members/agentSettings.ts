// The one source of the rules between a member, the agent form and the
// settings of an agent (PRD 11.6, 11.8; docs/design-m3.md, sections 3.2,
// 10.1 and 12). The Edit dialog and Add agent use them, and the agent form
// of issue #283 imports them from here. Pure functions: no React and no DOM.

import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { MemberView } from "../../bindings/MemberView";
import type { NewAgent } from "../../bindings/NewAgent";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { trimAbout } from "../agentForm/validate";

/** The range of the compaction threshold (`COMPACT_THRESHOLD_RANGE`, section 3.2). */
export const THRESHOLD_MIN = 50;
export const THRESHOLD_MAX = 95;

/**
 * The defaults of the core when the settings page has no value
 * (`AgentDefaults::default`, section 12): Edit in worktree (PRD 6.4),
 * compact for an agent, restart for the moderator, 75 %, worktree on. The UI
 * uses them until it has read `get_agent_defaults`, and when that read
 * fails. A new agent never falls back to Full auto.
 */
export const BUILT_IN_DEFAULTS: AgentDefaults = {
  permissionPreset: "edit_worktree",
  workerPolicy: "compact",
  moderatorPolicy: "restart",
  compactThreshold: 75,
  worktree: true,
  roles: {},
};

/**
 * The preset that a member runs on, as `Member::launch_preset` of the core
 * gives it. Issue #361: a row with no stored preset never runs on Full auto;
 * it runs on Edit in worktree (PRD 6.4), and `get_member_settings` gives the
 * same preset. An agent of M1 or M2 has a stored Full auto (decision 8).
 */
export function memberPreset(member: MemberView): PermissionPreset {
  return member.permissionPreset ?? "edit_worktree";
}

/**
 * The value of the agent form in edit mode. `prompt` is the current prompt
 * of the agent from the core (`get_member_settings`): `MemberView` has no
 * prompt, because the core sends the view at each status change.
 */
export function agentOfMember(member: MemberView, prompt: string): NewAgent {
  return {
    name: member.name,
    role: member.role,
    provider: member.provider ?? "",
    model: member.model,
    effort: member.effort,
    about: member.about,
    prompt,
    isModerator: member.isModerator,
    worktree: member.worktreePath !== null,
    permissionPreset: memberPreset(member),
    contextPolicy: member.contextPolicy,
    compactThreshold: member.compactThreshold,
  };
}

/**
 * The settings that `edit_member` gets from the value of the form. It
 * replaces all of them, so each field comes from the form. The role and the
 * prompt go as the user typed them: the UI does not change user text (#293,
 * docs/design-m4.md, section 13.3). Only a text of white space only goes as
 * an empty text, so that no role is " ". A form with no policy or no
 * threshold keeps the value of the member.
 */
export function settingsOf(agent: NewAgent, member: MemberView): AgentSettings {
  const model = agent.model?.trim() ?? "";
  return {
    role: blankToEmpty(agent.role),
    about: trimAbout(agent.about),
    prompt: blankToEmpty(agent.prompt),
    model: model.length === 0 ? null : model,
    effort: agent.effort,
    permissionPreset: agent.permissionPreset,
    contextPolicy: agent.contextPolicy ?? member.contextPolicy,
    compactThreshold: agent.compactThreshold ?? member.compactThreshold,
  };
}

/** The text as typed, or `""` when it is white space only. */
function blankToEmpty(text: string): string {
  return text.trim().length === 0 ? "" : text;
}

/** The error of a threshold, or `null`. `null` is "the default" and has no error. */
export function thresholdError(threshold: number | null): string | null {
  if (threshold === null) {
    return null;
  }
  return Number.isInteger(threshold) && threshold >= THRESHOLD_MIN && threshold <= THRESHOLD_MAX
    ? null
    : `Enter a whole number from ${THRESHOLD_MIN} to ${THRESHOLD_MAX} (percent).`;
}

/**
 * The fields of a new agent that come from the defaults (section 12): the
 * preset and the threshold. `defaults` is `undefined` before the read and
 * after a failed read: then the built-in defaults apply.
 */
export function defaultFields(
  defaults: AgentDefaults | undefined,
): Pick<NewAgent, "permissionPreset" | "compactThreshold"> {
  const source = defaults ?? BUILT_IN_DEFAULTS;
  return { permissionPreset: source.permissionPreset, compactThreshold: source.compactThreshold };
}

/** The default fields that the user changed in the form. */
export type ChangedDefaults = { permissionPreset: boolean; compactThreshold: boolean };

/**
 * The agent after the defaults came (or changed) while the form is open:
 * each default field that the user did not change takes the new default.
 */
export function withDefaults(
  agent: NewAgent,
  defaults: AgentDefaults | undefined,
  changed: ChangedDefaults,
): NewAgent {
  const fields = defaultFields(defaults);
  return {
    ...agent,
    permissionPreset: changed.permissionPreset ? agent.permissionPreset : fields.permissionPreset,
    compactThreshold: changed.compactThreshold ? agent.compactThreshold : fields.compactThreshold,
  };
}

/**
 * The agent with the context policy of the defaults when the form left it
 * `null`: the moderator policy for the moderator, else the worker policy
 * (section 12). With no defaults, the built-in defaults.
 */
export function withPolicy(agent: NewAgent, defaults: AgentDefaults | undefined): NewAgent {
  if (agent.contextPolicy !== null) {
    return agent;
  }
  const source = defaults ?? BUILT_IN_DEFAULTS;
  return {
    ...agent,
    contextPolicy: agent.isModerator ? source.moderatorPolicy : source.workerPolicy,
  };
}
