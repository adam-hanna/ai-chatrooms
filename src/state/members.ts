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

/**
 * The order of the members in the members panel and in the select of the view
 * "Agents" (design-m5 15.2): the moderator, the other agents by
 * join, the human, the removed members. The sort is stable, so members of
 * one group with the same join keep the order of the snapshot.
 */
export function memberOrder(members: readonly MemberView[]): MemberView[] {
  const group = (member: MemberView): number => {
    if (isRemoved(member)) return 3;
    if (member.isModerator) return 0;
    return member.kind === "human" ? 2 : 1;
  };
  return [...members].sort((a, b) => {
    const order = group(a) - group(b);
    if (order !== 0) return order;
    return group(a) === 1 ? a.joinedSeq - b.joinedSeq : 0;
  });
}

// The safety warning of a member (`presetWarning`) and its badge are in
// `src/features/members/presetWarning.ts` and `PresetWarningBadge.tsx`.
