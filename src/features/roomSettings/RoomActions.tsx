// The room actions: Export and Delete room (PRD 11.8; docs/design-m4.md,
// sections 8.2, 8.3 and 14.3). Issue 4.3 builds them. Until then this
// component shows nothing, so that the M3 room view does not change.

import type { JSX } from "react";
import type { ExportFormat } from "../../bindings/ExportFormat";
import type { ExportReceipt } from "../../bindings/ExportReceipt";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomSummary } from "../../bindings/RoomSummary";

/**
 * The props of design-m4 14.3. `RoomView` mounts this component in the room
 * header for each room state, also for a closed room: Delete is only for a
 * closed room (8.3), and the room settings do not show for a closed room.
 */
export type RoomActionsProps = {
  /** The room. Its `state` tells which action shows. */
  room: RoomSummary;
  /**
   * Each member of the room, also a removed one. The confirmation of Delete
   * lists the worktree paths (`worktreePath`), which stay on disk (8.3).
   */
  members: MemberView[];
  /**
   * Exports the room after the warning of 8.2. The core opens the save
   * panel. `null`: the user cancelled. Rejects with a `CoreError`.
   */
  onExport(format: ExportFormat): Promise<ExportReceipt | null>;
  /** Deletes the closed room after the confirmation of 8.3. Rejects with a `CoreError`. */
  onDelete(): Promise<void>;
};

export function RoomActions(_props: RoomActionsProps): JSX.Element | null {
  return null;
}
