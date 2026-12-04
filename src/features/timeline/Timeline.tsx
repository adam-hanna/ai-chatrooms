import type { JSX } from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageView } from "../../bindings/MessageView";

/**
 * The room timeline (PRD 11.2). A placeholder: issue #70 builds it.
 *
 * `messages` is in `seq` order with no gap. `members` holds each member of the
 * room by ID, also the human. `from` and `to` of a message are member IDs.
 *
 * Layout (design 8.4): `RoomView` gives this component a flex column slot with
 * a fixed height that does not scroll. Make the root element fill the slot
 * (`flex: 1 1 auto; min-height: 0`) and scroll it (`overflow-y: auto`). This
 * component owns its scroll element, for example with a ref to its root.
 */
export function Timeline(props: {
  messages: MessageView[];
  members: Record<string, MemberView>;
}): JSX.Element {
  return (
    <p className="muted">
      Timeline: {props.messages.length} {props.messages.length === 1 ? "message" : "messages"}.
    </p>
  );
}
