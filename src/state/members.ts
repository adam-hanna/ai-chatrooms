import type { MemberView } from "../bindings/MemberView";

/**
 * Tells if the member left the room (`MemberView.removed`). The core also
 * returns a removed member, so that the UI can show the name of each sender.
 * Never show a removed member as active, and never offer it as a recipient.
 * M1 removes no member.
 */
export function isRemoved(member: MemberView): boolean {
  return member.removed;
}

// The safety warning of a member (`presetWarning`) and its badge are in
// `src/features/members/presetWarning.ts` and `PresetWarningBadge.tsx`.
