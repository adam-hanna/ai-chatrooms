import type { MemberView } from "../bindings/MemberView";

/**
 * Tells if the member left the room (`MemberView.removed`, PR #110). The core
 * also returns a removed member, so that the UI can show the name of each
 * sender. Never show a removed member as active, and never offer it as a
 * recipient. M1 removes no member.
 *
 * The check also compiles before `removed` is in `MemberView`. When it is,
 * this body is `return member.removed;`.
 */
export function isRemoved(member: MemberView): boolean {
  return "removed" in member && member.removed === true;
}
