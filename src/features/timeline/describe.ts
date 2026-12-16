// Pure functions of the timeline: the text of the sender and the recipients,
// what the live region says, the lines of decisions and room events, the
// filters and the place of each room event. No React and no DOM.

import type { CatchUpKind } from "../../bindings/CatchUpKind";
import type { ContextTrigger } from "../../bindings/ContextTrigger";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageKind } from "../../bindings/MessageKind";
import type { MessageView } from "../../bindings/MessageView";
import type { RoomEventKind } from "../../bindings/RoomEventKind";
import type { RoomEventView } from "../../bindings/RoomEventView";
import type { RoutingDecisionView } from "../../bindings/RoutingDecisionView";
import { isRemoved } from "../../state/members";
import { tokensText } from "../members/contextText";

/** The label of each kind (PRD 7.1). */
export const KIND_LABELS: Record<MessageKind, string> = {
  message: "message",
  task: "task",
  result: "result",
  question: "question",
  fyi: "fyi",
  system: "system",
  decision: "decision",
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

// ---------------------------------------------------------------------------
// M2: routing decisions, room events and filters (docs/design-m2.md, 11.4).

/**
 * A part of a line of text: a fixed text of the app, or a member name. The
 * render puts each name in a `bdi`, so that a name cannot change the order
 * of the text around it.
 */
export type Part = string | { name: string };

/** The text of `parts`, for a test or a screen reader. */
export function partsText(parts: readonly Part[]): string {
  return parts.map((part) => (typeof part === "string" ? part : part.name)).join("");
}

/** The most characters of a note or a reason (the hub counts Unicode scalar values). */
export const NOTE_LIMIT = 280;

/** The count of characters as the hub counts them (Rust `chars().count()`). */
export function charCount(text: string): number {
  let count = 0;
  for (const _ of text) {
    count += 1;
  }
  return count;
}

/**
 * The name of a member in a line of the timeline. The human is "you" (or
 * "You" at the start of a sentence).
 */
export function actorPart(members: Record<string, MemberView>, id: string, start: boolean): Part {
  if (members[id]?.kind === "human") {
    return start ? "You" : "you";
  }
  return { name: memberName(members, id) };
}

/** The parts of a list of members: "a", "a and b", "a, b and c". */
function listParts(members: Record<string, MemberView>, ids: readonly string[]): Part[] {
  if (ids.length === 0) {
    return ["nobody"];
  }
  const parts: Part[] = [];
  ids.forEach((id, index) => {
    if (index > 0) {
      parts.push(index === ids.length - 1 ? " and " : ", ");
    }
    parts.push(actorPart(members, id, false));
  });
  return parts;
}

/**
 * The line under a decided message (PRD 11.2), with no note: "lead routed
 * this to reviewer", "lead dismissed this", "lead answered this in #44".
 * `replySeq` is the seq of the reply, when the cache has it. The note or the
 * reason shows after the line as Markdown (design 8.5).
 */
export function decisionParts(
  decision: RoutingDecisionView,
  members: Record<string, MemberView>,
  replySeq: number | null,
): Part[] {
  const by = actorPart(members, decision.decidedBy, true);
  switch (decision.action) {
    case "route":
      return [by, " routed this to ", ...listParts(members, decision.to)];
    case "dismiss":
      return [by, " dismissed this"];
    case "reply":
      return replySeq === null ? [by, " answered this"] : [by, ` answered this in #${replySeq}`];
    // M5 (docs/design-m5.md, section 15.4). Issue 3.3 makes the M5 rows.
    case "allow":
      return members[decision.decidedBy]?.kind === "human"
        ? ["Delivered by you."]
        : ["Allowed by ", actorPart(members, decision.decidedBy, false), "."];
    case "redirect":
      return [by, " sent this to ", ...listParts(members, decision.to)];
    case "refuse":
      return members[decision.decidedBy]?.kind === "human"
        ? ["You dismissed this"]
        : [by, " refused this"];
    default:
      return unknownValue(decision.action, [by, " decided this"]);
  }
}

/** The seq of the reply that decided message `seq` (`repliesOf`), or `null`. */
export function replySeqOf(
  replies: ReadonlyMap<string, number>,
  seq: number,
  decision: RoutingDecisionView | null,
): number | null {
  if (decision === null || decision.action !== "reply") {
    return null;
  }
  return replies.get(replyKey(seq, decision.decidedBy)) ?? null;
}

/**
 * The first reply of each sender to each message: the key is
 * `replyKey(replyTo, from)`, the value the seq of the reply.
 */
export function repliesOf(messages: readonly MessageView[]): Map<string, number> {
  const replies = new Map<string, number>();
  for (const message of messages) {
    if (message.replyTo === null) {
      continue;
    }
    const key = replyKey(message.replyTo, message.from);
    const known = replies.get(key);
    if (known === undefined || message.seq < known) {
      replies.set(key, message.seq);
    }
  }
  return replies;
}

function replyKey(seq: number, from: string): string {
  return `${seq}\u0000${from}`;
}

const CATCH_UP_TEXT: Record<CatchUpKind, string> = {
  none: "",
  last_messages: " It gets the last messages of the room with its first turn.",
  moderator_summary: " The moderator writes a summary for it.",
};

/**
 * The line of a room event (PRD 11.2). `time` formats a time of the core
 * (the end of a turn limit).
 */
export function eventParts(
  kind: RoomEventKind,
  members: Record<string, MemberView>,
  time: (millis: number) => string,
): Part[] {
  switch (kind.type) {
    case "member_joined":
      return [
        actorPart(members, kind.member, true),
        // M3: an adopted session (docs/design-m3.md, section 9.2).
        kind.adopted === true ? " joined the room with its own session." : " joined the room.",
        CATCH_UP_TEXT[kind.catchUp] ?? "",
      ];
    case "member_left":
      return [actorPart(members, kind.member, true), " left the room."];
    case "paused":
      return [
        kind.reason === "turn_budget"
          ? "The room paused: the turn budget is used."
          : "You paused the room.",
      ];
    case "resumed":
      return ["You resumed the room."];
    case "closed":
      return ["The room is closed."];
    case "reopened":
      return ["You reopened the room."];
    case "depth_capped":
      return [
        `Message #${kind.seq} was held: its depth ${kind.depth} is over the depth cap of ${kind.cap}. No agent got it.`,
      ];
    case "continued":
      return [`You continued message #${kind.seq}. It was delivered at depth 0.`];
    case "turn_limit_hit":
      return [
        actorPart(members, kind.member, true),
        ` used ${kind.limit} turns in an hour. Its deliveries wait until ${time(kind.until)}.`,
      ];
    case "routing_escalated":
      return [`Nobody routed message #${kind.seq} in time. It needs you now.`];
    case "close_proposed":
      return [actorPart(members, kind.by, true), ` proposes to close the room (#${kind.seq}).`];
    case "close_declined":
      return [`You kept the room open (#${kind.seq}).`];
    case "settings_changed":
      return ["The room settings changed."];
    case "brief_changed":
      return ["The brief changed. Agents get the new brief with their next turn."];
    // M3 (docs/design-m3.md, sections 3.4 and 13.4).
    case "compacted":
      return [
        actorPart(members, kind.member, true),
        compactedText(kind.beforeTokens, kind.afterTokens),
        kind.cause === "provider" ? " (by its CLI)." : `${triggerText(kind.trigger)}.`,
      ];
    case "compaction_failed":
      return [
        actorPart(members, kind.member, true),
        `: the compaction failed${triggerText(kind.trigger)}. Its context stays as it was.`,
      ];
    case "restarted":
      return kind.reason === "start_fresh"
        ? [
            actorPart(members, kind.member, true),
            " started fresh: a new session with the last messages of the room.",
          ]
        : [
            actorPart(members, kind.member, true),
            ` restarted with a handoff note${triggerText(kind.trigger)}.`,
          ];
    case "restart_failed":
      return [
        actorPart(members, kind.member, true),
        ": the restart with a handoff note failed. Its session stays.",
      ];
    case "member_edited":
      return [actorPart(members, kind.member, true), " was edited."];
    case "full_auto_notice":
      return [
        "These agents run on Full auto because an earlier version had no other preset: ",
        ...listParts(members, kind.members),
        ". Use Edit to change it.",
      ];
    // Issue #370 (docs/design-m4.md, section 20.7).
    case "repo_trust_notice":
      return [
        "This version asks you to trust the settings of each repository. No repository is trusted yet, so from its next start each agent of this room starts without the settings files and instruction files of its repository. Room settings has the switch.",
      ];
    // M4 (docs/design-m4.md, section 6.3).
    case "route_changed":
      return kind.route === "api_key"
        ? [actorPart(members, kind.member, true), " now uses your API key."]
        : [actorPart(members, kind.member, true), " uses your subscription again."];
    // M5 (docs/design-m5.md, section 15.4).
    case "moderator_set":
      return kind.replaced
        ? ["The moderator was replaced."]
        : [actorPart(members, kind.member, true), " is the moderator now."];
    case "gate_notice":
      return [
        "From this version, the moderator decides each message between agents. A room with no moderator holds these messages for you.",
      ];
    case "earlier_moderator_replaced":
      return [
        actorPart(members, kind.member, true),
        " now runs with no repository access, in a new session: each moderator does only the work of a moderator. Its earlier session ended.",
        ...(kind.worktreePath === null
          ? []
          : [
              ` Its earlier worktree stays at ${kind.worktreePath}${kind.branch === null ? "" : ` (branch ${kind.branch})`}. The app does not delete it.`,
            ]),
      ];
    default:
      return unknownValue(kind, ["Room event."]);
  }
}

/**
 * The size of a compaction (section 8.3): "was compacted: 182k → 41k
 * tokens". The hub writes `afterTokens` later into the same event (section
 * 8.4), so the text changes when the event comes again.
 */
function compactedText(before: number | null, after: number | null): string {
  if (before !== null && after !== null) {
    return ` was compacted: ${tokensText(before)} → ${tokensText(after)} tokens`;
  }
  if (before !== null) {
    return ` was compacted at ${tokensText(before)} tokens`;
  }
  if (after !== null) {
    return ` was compacted: now ${tokensText(after)} tokens`;
  }
  return " was compacted";
}

/** Who asked for a compaction or a restart, as the end of a line. */
function triggerText(trigger: ContextTrigger | null): string {
  switch (trigger) {
    case null:
      return "";
    case "human":
      return " (you asked)";
    case "moderator":
      return " (the moderator asked)";
    case "threshold":
      return " (the threshold)";
    default:
      return unknownValue(trigger, "");
  }
}

/** The members that a room event names, for the member filter. */
export function eventMembers(kind: RoomEventKind): string[] {
  switch (kind.type) {
    case "member_joined":
    case "member_left":
    case "turn_limit_hit":
    case "compacted":
    case "compaction_failed":
    case "restarted":
    case "restart_failed":
    case "member_edited":
    case "route_changed":
    case "moderator_set":
    case "earlier_moderator_replaced":
      return [kind.member];
    case "full_auto_notice":
      return kind.members;
    case "close_proposed":
      return [kind.by];
    default:
      return [];
  }
}

/**
 * The filters of the timeline (PRD 11.2). `null` is no filter. The kind
 * `events` shows only the room events.
 */
export type TimelineFilter = { member: string | null; kind: MessageKind | "events" | null };

export const NO_FILTER: TimelineFilter = { member: null, kind: null };

export function isFiltered(filter: TimelineFilter): boolean {
  return filter.member !== null || filter.kind !== null;
}

/**
 * A message matches the member filter when the member sent it, gets it, or
 * decided it, or a route sent it to the member. An undecided message also
 * matches the moderator (`moderator`, its member ID, or `null`): the
 * moderator has a delivery of it (design-m2 5.4).
 */
export function messageMatches(
  message: MessageView,
  filter: TimelineFilter,
  moderator: string | null = null,
): boolean {
  if (filter.kind !== null && filter.kind !== message.kind) {
    return false;
  }
  const id = filter.member;
  if (id === null) {
    return true;
  }
  return (
    message.from === id ||
    message.to.includes(id) ||
    message.decision?.decidedBy === id ||
    (message.decision?.to.includes(id) ?? false) ||
    (id === moderator && isUndecided(message))
  );
}

/** The message needs routing: `needs_routing` or `needs_human`, with no decision. */
export function isUndecided(message: MessageView): boolean {
  return (
    message.decision === null &&
    (message.routingState === "needs_routing" || message.routingState === "needs_human")
  );
}

/**
 * The seq of the message of a room event that can carry a control of the
 * human (Continue, or Accept and Keep open), else `null`. The timeline shows
 * such an event when its message shows, so that a filter never hides the
 * control of a message that shows.
 */
export function controlSeq(kind: RoomEventKind): number | null {
  return kind.type === "depth_capped" || kind.type === "close_proposed" ? kind.seq : null;
}

/** A room event matches the member filter when it names the member. */
export function eventMatches(event: RoomEventView, filter: TimelineFilter): boolean {
  if (filter.kind !== null && filter.kind !== "events") {
    return false;
  }
  return filter.member === null || eventMembers(event.kind).includes(filter.member);
}

/** Where the room events show: at the top of the list, or after a message. */
export type PlacedEvents = { top: RoomEventView[]; after: Map<number, RoomEventView[]> };

/**
 * Puts each event after the last shown message whose seq is at most its
 * `atSeq` (design-m2 3.4: an event shows after the message `atSeq`). An event
 * with `atSeq` below `lowerBound` belongs before the shown messages and is
 * not shown. An event before the first shown message, and each event when
 * no message shows, goes to the top. `shownSeqs` is in seq order; `events`
 * keeps its order in each place.
 */
export function placeEvents(
  events: readonly RoomEventView[],
  shownSeqs: readonly number[],
  lowerBound: number,
): PlacedEvents {
  const placed: PlacedEvents = { top: [], after: new Map() };
  for (const event of events) {
    if (event.atSeq < lowerBound) {
      continue;
    }
    const seq = lastAtOrBelow(shownSeqs, event.atSeq);
    if (seq === null) {
      placed.top.push(event);
    } else {
      const list = placed.after.get(seq);
      if (list === undefined) {
        placed.after.set(seq, [event]);
      } else {
        list.push(event);
      }
    }
  }
  return placed;
}

function lastAtOrBelow(seqs: readonly number[], value: number): number | null {
  let low = 0;
  let high = seqs.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if ((seqs[middle] ?? Number.POSITIVE_INFINITY) <= value) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  return low === 0 ? null : (seqs[low - 1] ?? null);
}

/** A value that a newer core can send and this UI does not know. */
function unknownValue<T>(_value: never, fallback: T): T {
  return fallback;
}
