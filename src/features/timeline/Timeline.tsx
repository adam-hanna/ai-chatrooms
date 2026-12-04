import type { JSX } from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageView } from "../../bindings/MessageView";

/**
 * The room timeline (PRD 11.2). A placeholder: issue #70 builds it.
 *
 * `messages` is in `seq` order with no gap. `members` holds each member of the
 * room by ID. `from` and `to` of a message are member IDs.
 */
export function Timeline(props: {
  messages: MessageView[];
  members: Record<string, MemberView>;
}): JSX.Element {
  return (
    <p className="placeholder">
      Timeline: {props.messages.length} {props.messages.length === 1 ? "message" : "messages"}.
    </p>
  );
}
