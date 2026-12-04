import type { JSX } from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { isRemoved } from "../../state/members";

/**
 * The members panel (PRD 11.4). A placeholder: issue #71 builds it.
 *
 * `members` holds each member of the room, also the human, in the order of the
 * snapshot, also a removed member: never show it as active (`isRemoved` in
 * `src/state/members.ts`). `providers` is the last status of each provider. `activity` holds
 * the live text and tool of the current turn of a member, by member ID (see
 * `MemberActivity` in `src/state/reducer.ts`). `onRetry` rejects with a
 * `CoreError` (`src/core/errors.ts`): show its message near the Retry button.
 *
 * Layout (design 8.4): `RoomView` gives this component a slot with a fixed
 * height that scrolls. This component needs no scroll code.
 */
export function MembersPanel(props: {
  members: MemberView[];
  providers: ProviderStatus[];
  activity: Record<string, { turnId: string | null; text: string; tool: string | null }>;
  onRetry: (memberId: string) => Promise<void>;
}): JSX.Element {
  const agents = props.members.filter(
    (member) => member.kind === "agent" && !isRemoved(member),
  ).length;
  return (
    <p className="muted">
      Members: {agents} {agents === 1 ? "agent" : "agents"}.
    </p>
  );
}
