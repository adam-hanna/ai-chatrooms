import type { MemberKind } from "../bindings/MemberKind";
import type { MemberView } from "../bindings/MemberView";
import type { PermissionPreset } from "../bindings/PermissionPreset";

/**
 * Tells if the member left the room (`MemberView.removed`). The core also
 * returns a removed member, so that the UI can show the name of each sender.
 * Never show a removed member as active, and never offer it as a recipient.
 * M1 removes no member.
 */
export function isRemoved(member: MemberView): boolean {
  return member.removed;
}

/**
 * The warning of a member that is not removed:
 * - `full_auto`: the agent runs with the safety checks of its CLI off.
 * - `unknown`: the app does not know the preset (or the agent has none).
 *   Treat it as Full auto: the warning fails closed.
 * - `null`: no warning.
 *
 * PR #120 has the same rule for the member cards (`memberText.ts`). When
 * both are in `develop`, one change can keep one copy.
 */
export type PresetWarning = "full_auto" | "unknown" | null;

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
