// The safety warning of a member (PRD 6.4, PRD 12 "Full auto is visible").
//
// This is the one decision of the UI that says if a member shows a warning
// badge. It fails closed: only a preset that is known to be safe shows no
// warning. A preset that is missing on an agent, a preset that this version
// does not know (the core is newer than the UI), and a member kind that this
// version does not know each give the warning "unknown", which the UI shows
// as prominently as Full auto.
//
// It is the one rule of the app. The member cards use `presetWarning`. The
// room header and the note of the members panel use `roomWarnings`, which
// calls it for each member. The badge is `PresetWarningBadge`.

import type { MemberKind } from "../../bindings/MemberKind";
import type { MemberView } from "../../bindings/MemberView";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { isRemoved } from "../../state/members";

/**
 * `full_auto`: the agent runs with the safety checks of its CLI off.
 * `unknown`: the app does not know the preset. Treat it as Full auto.
 * `null`: no warning.
 */
export type PresetWarning = "full_auto" | "unknown" | null;

/** The order in which the header and the panel note show the warnings. */
const WARNING_ORDER = [
  "full_auto",
  "unknown",
] as const satisfies readonly NonNullable<PresetWarning>[];

/**
 * The warnings of the members of a room that are not removed, each one time,
 * in a fixed order. Both can show. An empty list: no warning.
 */
export function roomWarnings(members: readonly MemberView[]): NonNullable<PresetWarning>[] {
  const found = new Set<PresetWarning>();
  for (const member of members) {
    if (!isRemoved(member)) {
      found.add(presetWarning(member.permissionPreset, member.kind));
    }
  }
  return WARNING_ORDER.filter((warning) => found.has(warning));
}

/**
 * Gives the warning of a member that is not removed. A removed member shows
 * no warning, because it does not run (the caller checks `isRemoved`).
 */
export function presetWarning(preset: PermissionPreset | null, kind: MemberKind): PresetWarning {
  switch (kind) {
    case "agent":
      return agentWarning(preset);
    case "human":
    case "external":
      // The app does not run these members, so their preset means nothing.
      return null;
    default:
      return unknownKind(kind, preset);
  }
}

function agentWarning(preset: PermissionPreset | null): PresetWarning {
  if (preset === null) {
    // M1 runs each agent on Full auto. An agent with no preset is not safe.
    return "unknown";
  }
  switch (preset) {
    case "full_auto":
      return "full_auto";
    case "ask":
    case "edit_worktree":
      return null;
    default:
      return unknownPreset(preset);
  }
}

/** A preset that this version does not know. The `never` type makes a missing case fail the type check. */
function unknownPreset(_preset: never): PresetWarning {
  return "unknown";
}

/**
 * A member kind that this version does not know. The app can run it, so the
 * preset decides as for an agent: only a known safe preset shows no warning.
 */
function unknownKind(_kind: never, preset: PermissionPreset | null): PresetWarning {
  return agentWarning(preset);
}
