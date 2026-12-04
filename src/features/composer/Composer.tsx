import type { JSX } from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageDraft } from "../../bindings/MessageDraft";

/**
 * The composer (PRD 11.3). A placeholder: issue #70 builds it.
 *
 * `members` holds each member of the room that is not removed, also the
 * human, in the order of the snapshot. `onSend` posts the draft as the human to the room that the UI
 * shows. It rejects with a `CoreError` (`src/core/errors.ts`): show its message
 * near the send button and decide on `kind`, never on the text. `disabled` is
 * `true` when the room does not take messages.
 *
 * Layout (design 8.4): `RoomView` puts this component below the timeline, with
 * the height of its content. Limit the height of the text box here.
 */
export function Composer(props: {
  members: MemberView[];
  disabled: boolean;
  onSend: (draft: MessageDraft) => Promise<void>;
}): JSX.Element {
  return (
    <p className="muted">
      Composer{props.disabled ? " (disabled)" : ""}: {props.members.length} members.
    </p>
  );
}
