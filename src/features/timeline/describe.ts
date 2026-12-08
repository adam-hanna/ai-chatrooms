// Pure functions of the timeline: the text of the sender and the recipients,
// and what the live region says. No React and no DOM.

import type { MemberView } from "../../bindings/MemberView";
import type { MessageKind } from "../../bindings/MessageKind";
import type { MessageView } from "../../bindings/MessageView";
import { isRemoved } from "../../state/members";

/** The label of each kind (PRD 7.1). */
export const KIND_LABELS: Record<MessageKind, string> = {
  message: "message",
  task: "task",
  result: "result",
  question: "question",
  fyi: "fyi",
  system: "system",
};

/** The text for a member ID that is not in `members`. */
export const UNKNOWN_MEMBER = "unknown member";

export function memberName(members: Record<string, MemberView>, id: string): string {
  return members[id]?.name ?? UNKNOWN_MEMBER;
}

/**
 * The recipients of a message as names. When `to` holds each agent of the
 * room except the sender, and the room has two or more such agents, the
 * agents show as one item "all agents". A recipient that is not an agent
 * (the human) still shows by name.
 */
export function recipientNames(
  message: MessageView,
  members: Record<string, MemberView>,
): string[] {
  const to = new Set(message.to);
  const others = Object.values(members).filter(
    (member) => member.kind === "agent" && !isRemoved(member) && member.id !== message.from,
  );
  const toAll = others.length >= 2 && others.every((member) => to.has(member.id));
  if (!toAll) {
    return message.to.map((id) => memberName(members, id));
  }
  const agentIds = new Set(others.map((member) => member.id));
  return [
    "all agents",
    ...message.to.filter((id) => !agentIds.has(id)).map((id) => memberName(members, id)),
  ];
}

/**
 * What the live region says after a change of the messages, or `null`.
 *
 * It says each new message (a `seq` greater than the last `seq` of
 * `previous`) that the human did not send, and each member that a message
 * newly failed for. It does not read the bodies: a body can be long, and the
 * human reads it in the timeline. Older messages that come into the list say
 * nothing, so a read of the room again does not repeat the room.
 */
export function announcement(
  previous: readonly MessageView[],
  next: readonly MessageView[],
  members: Record<string, MemberView>,
): string | null {
  const previousLast = previous.at(-1)?.seq ?? 0;
  const parts: string[] = [];
  const incoming = next.filter(
    (message) => message.seq > previousLast && members[message.from]?.kind !== "human",
  );
  const newest = incoming.at(-1);
  if (newest !== undefined) {
    const from = memberName(members, newest.from);
    parts.push(
      incoming.length === 1
        ? `New message #${newest.seq} from ${from}, ${KIND_LABELS[newest.kind]}.`
        : `${incoming.length} new messages. The last is #${newest.seq} from ${from}.`,
    );
  }
  const failedBefore = new Map<number, readonly string[]>();
  for (const message of previous) {
    if (message.failedFor.length > 0) {
      failedBefore.set(message.seq, message.failedFor);
    }
  }
  // Only the messages that `previous` had: an older message that comes into
  // the list is not news.
  const previousFirst = previous[0]?.seq ?? previousLast + 1;
  for (const message of next) {
    if (
      message.seq < previousFirst ||
      message.seq > previousLast ||
      message.failedFor.length === 0
    ) {
      continue;
    }
    const before = failedBefore.get(message.seq) ?? [];
    const added = message.failedFor.filter((id) => !before.includes(id));
    if (added.length > 0) {
      const names = added.map((id) => memberName(members, id)).join(", ");
      parts.push(`Message #${message.seq} was not delivered to ${names}.`);
    }
  }
  return parts.length > 0 ? parts.join(" ") : null;
}
