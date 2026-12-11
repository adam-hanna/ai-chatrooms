// The approvals tray (PRD 11.5; docs/design-m3.md, section 13.5).
// Wave 0 (#270) gives the props. Issue #281 builds the tray.

import type { JSX } from "react";
import type { ApprovalAnswer } from "../../bindings/ApprovalAnswer";
import type { ApprovalView } from "../../bindings/ApprovalView";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomSummary } from "../../bindings/RoomSummary";

export type ApprovalsTrayProps = {
  /** The open requests of each room. */
  approvals: ApprovalView[];
  rooms: Record<string, RoomSummary>;
  /** The member of a request, or `null` when the state has no such member. */
  members: (memberId: string) => MemberView | null;
  /** Rejects with a `CoreError`. */
  onAnswer: (approvalId: string, answer: ApprovalAnswer) => Promise<void>;
};

/** The stub of wave 0: it shows the count of the open requests only. */
export function ApprovalsTray(props: ApprovalsTrayProps): JSX.Element {
  return (
    <section className="approvals-tray" aria-label="Approvals">
      <p>{`${props.approvals.length} open requests. The tray is not built yet.`}</p>
    </section>
  );
}
