// The notice when another screen deleted the room that this screen showed
// (docs/design-phone.md, section 11.2; phone issue 1.3). The state moved to
// the next room already (`reduceRoomDeleted`): this notice tells the user why.
// A delete of this screen shows no notice.

import type { JSX } from "react";

/** The sentence of the design (section 11.2). */
export const ROOM_DELETED = "This room was deleted.";

export type RoomDeletedNoticeProps = {
  /** The room that another screen deleted, or `null`. */
  deleted: { roomId: string; name: string } | null;
  onDismiss: () => void;
};

export function RoomDeletedNotice(props: RoomDeletedNoticeProps): JSX.Element | null {
  if (props.deleted === null) {
    return null;
  }
  return (
    <div className="notice notice-error" role="status">
      <span>
        {ROOM_DELETED}
        {props.deleted.name.length > 0 && (
          <>
            {" "}
            (<bdi>{props.deleted.name}</bdi>)
          </>
        )}
      </span>{" "}
      <button type="button" onClick={props.onDismiss}>
        OK
      </button>
    </div>
  );
}
