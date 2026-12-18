// The texts of the state of a room. The room header and the sidebar use them
// (docs/design-m2.md, section 11.4).

import type { PauseReason } from "../../bindings/PauseReason";
import type { RoomSummary } from "../../bindings/RoomSummary";

/**
 * The state labels of a room. Quiet is a room that is `running` and `quiet`,
 * with no message that waits for a decision: the hub can call a room with
 * a message in `needs_human` quiet, and the UI then does not (design-m5
 * 15.3 and 16, "Quiet room").
 */
export type RoomStateLabel = "Running" | "Paused" | "Quiet" | "Closed";

export function roomStateLabel(
  room: Pick<RoomSummary, "state" | "quiet" | "waiting" | "needsRouting">,
): RoomStateLabel {
  switch (room.state) {
    case "running":
      return room.quiet && room.waiting + room.needsRouting === 0 ? "Quiet" : "Running";
    case "paused":
      return "Paused";
    case "closed":
      return "Closed";
  }
}

/** Why the room is paused. `null` when no reason is known. */
export function pauseReasonText(reason: PauseReason | null): string | null {
  if (reason === null) {
    return null;
  }
  switch (reason) {
    case "human":
      return "Paused by you";
    case "turn_budget":
      return "Paused: the turn budget is used";
  }
}

/** The count of messages that the human did not see (docs/design-m2.md, 5.9). */
export function unreadCount(room: Pick<RoomSummary, "lastSeq" | "readSeq">): number {
  return Math.max(0, room.lastSeq - room.readSeq);
}
