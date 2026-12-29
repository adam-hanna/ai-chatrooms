import { describe, expect, test } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomEventView } from "../../bindings/RoomEventView";
import { HUMAN, member, message } from "../../state/testing";
import {
  announcement,
  charCount,
  decisionParts,
  eventMatches,
  eventMembers,
  eventParts,
  messageMatches,
  partsText,
  placeEvents,
  recipientNames,
} from "./describe";

const A = member("m-a", { name: "a" });
const B = member("m-b", { name: "b" });
const C = member("m-c", { name: "c" });

function byId(list: MemberView[]): Record<string, MemberView> {
  return Object.fromEntries(list.map((item) => [item.id, item]));
}

describe("recipientNames", () => {
  const members = byId([HUMAN, A, B, C]);

  test("gives the names of the IDs, in order", () => {
    expect(recipientNames(message(1, { from: A.id, to: [C.id, HUMAN.id] }), members)).toEqual([
      "c",
      "human",
    ]);
  });

  test("gives all agents when `to` holds each agent but the sender", () => {
    expect(recipientNames(message(1, { from: A.id, to: [B.id, C.id] }), members)).toEqual([
      "all agents",
    ]);
  });

  test("a removed agent does not count for all agents", () => {
    const removed = byId([HUMAN, A, B, member("m-c", { name: "c", removed: true })]);
    expect(recipientNames(message(1, { from: HUMAN.id, to: [A.id, B.id] }), removed)).toEqual([
      "all agents",
    ]);
  });

  test("one agent is a name, not all agents", () => {
    expect(recipientNames(message(1, { from: HUMAN.id, to: [A.id] }), byId([HUMAN, A]))).toEqual([
      "a",
    ]);
  });

  test("an ID that is not a member gives unknown member", () => {
    expect(recipientNames(message(1, { from: A.id, to: ["m-x"] }), members)).toEqual([
      "unknown member",
    ]);
  });
});

describe("announcement", () => {
  const members = byId([HUMAN, A, B]);

  test("an older message that comes into the list is not news", () => {
    const before = [message(5, { from: A.id }), message(6, { from: A.id })];
    const after = [message(4, { from: A.id, failedFor: [B.id] }), ...before];
    expect(announcement(before, after, members)).toBeNull();
  });

  test("a failure that was known is not news again", () => {
    const before = [message(1, { from: A.id, failedFor: [B.id] })];
    const after = [message(1, { from: A.id, failedFor: [B.id] })];
    expect(announcement(before, after, members)).toBeNull();
  });

  test("a new failure and a new message give one text", () => {
    const before = [message(1, { from: A.id })];
    const after = [message(1, { from: A.id, failedFor: [B.id] }), message(2, { from: B.id })];
    expect(announcement(before, after, members)).toBe(
      "New message #2 from b, message. Message #1 was not delivered to b.",
    );
  });

  test("the first messages of an empty room are news", () => {
    expect(announcement([], [message(1, { from: A.id })], members)).toBe(
      "New message #1 from a, message.",
    );
  });
});

describe("charCount", () => {
  test("counts Unicode scalar values, as the hub does", () => {
    expect(charCount("abc")).toBe(3);
    expect(charCount("😀😀")).toBe(2);
    expect(charCount("é")).toBe(2);
  });
});

describe("placeEvents", () => {
  function event(id: number, atSeq: number): RoomEventView {
    return { id, roomId: "room-1", atSeq, kind: { type: "resumed" }, createdAt: 1 };
  }
  const ids = (list: readonly RoomEventView[] | undefined) => (list ?? []).map((item) => item.id);

  test("puts each event after the last shown message at or below its atSeq", () => {
    const placed = placeEvents([event(1, 0), event(2, 3), event(3, 4), event(4, 9)], [2, 4, 6], 0);
    expect(ids(placed.top)).toEqual([1]);
    expect(ids(placed.after.get(2))).toEqual([2]);
    expect(ids(placed.after.get(4))).toEqual([3]);
    expect(ids(placed.after.get(6))).toEqual([4]);
  });

  test("leaves out each event below the lower bound", () => {
    const placed = placeEvents([event(1, 2), event(2, 4)], [5], 4);
    expect(ids(placed.top)).toEqual([2]);
    expect(placed.after.size).toBe(0);
  });
});

describe("messageMatches and eventMatches", () => {
  const routed = message(1, {
    from: A.id,
    to: [],
    kind: "task",
    decision: {
      decidedBy: B.id,
      action: "route",
      to: [C.id],
      note: null,
      decidedAt: 1,
      noticeSeq: null,
    },
  });

  test("a member matches as sender, recipient, decider or route target", () => {
    for (const id of [A.id, B.id, C.id]) {
      expect(messageMatches(routed, { member: id, kind: null })).toBe(true);
    }
    expect(messageMatches(routed, { member: HUMAN.id, kind: null })).toBe(false);
  });

  test("the kind matches the kind of the message; events matches only events", () => {
    expect(messageMatches(routed, { member: null, kind: "task" })).toBe(true);
    expect(messageMatches(routed, { member: null, kind: "message" })).toBe(false);
    expect(messageMatches(routed, { member: null, kind: "events" })).toBe(false);
    const joined: RoomEventView = {
      id: 1,
      roomId: "room-1",
      atSeq: 0,
      kind: { type: "member_joined", member: A.id, catchUp: "none", adopted: false },
      createdAt: 1,
    };
    expect(eventMatches(joined, { member: null, kind: "events" })).toBe(true);
    expect(eventMatches(joined, { member: null, kind: "task" })).toBe(false);
    expect(eventMatches(joined, { member: A.id, kind: null })).toBe(true);
    expect(eventMatches(joined, { member: B.id, kind: null })).toBe(false);
  });
});

describe("decisionParts", () => {
  const members = byId([HUMAN, A, B, C]);

  test("names the human as you, and lists the recipients", () => {
    const parts = decisionParts(
      {
        decidedBy: HUMAN.id,
        action: "route",
        to: [A.id, B.id, C.id],
        note: null,
        decidedAt: 1,
        noticeSeq: null,
      },
      members,
      null,
    );
    expect(partsText(parts)).toBe("You routed this to a, b and c");
  });

  test("an unknown member shows as unknown member", () => {
    const parts = decisionParts(
      { decidedBy: "m-x", action: "dismiss", to: [], note: "x", decidedAt: 1, noticeSeq: null },
      members,
      null,
    );
    expect(partsText(parts)).toBe("unknown member dismissed this");
  });
});

// #459 (docs/design-agent-view.md, section 6.7): the texts of a control
// action of the moderator, and the trigger "moderator" of its results.
describe("moderator_control", () => {
  const members = byId([HUMAN, A, B]);
  const time = () => "";
  const control = (action: "stop_turn" | "compact" | "restart", keep: boolean) =>
    ({ type: "moderator_control", member: B.id, by: A.id, action, keep }) as const;

  test("each action has the text of section 6.7, and the event names both members", () => {
    const cases = [
      [control("stop_turn", false), "a asked to stop the turn of b."],
      [control("compact", false), "a asked to compact b."],
      [control("compact", true), "a asked to compact b, with text to keep."],
      [control("restart", false), "a asked to restart b with a handoff note."],
    ] as const;
    for (const [kind, text] of cases) {
      expect(partsText(eventParts(kind, members, time))).toBe(text);
      expect(eventMembers(kind)).toEqual([B.id, A.id]);
    }
  });

  test("the keep text is never in the text, and the names are member names", () => {
    const parts = eventParts(control("compact", true), members, time);
    expect(parts).toContainEqual({ name: "a" });
    expect(parts).toContainEqual({ name: "b" });
  });

  test("the results of a request of the moderator say that the moderator asked", () => {
    const compacted = {
      type: "compacted",
      member: B.id,
      cause: "requested",
      trigger: "moderator",
      beforeTokens: null,
      afterTokens: null,
    } as const;
    expect(partsText(eventParts(compacted, members, time))).toBe(
      "b was compacted (the moderator asked).",
    );
    const failed = { type: "compaction_failed", member: B.id, trigger: "moderator" } as const;
    expect(partsText(eventParts(failed, members, time))).toBe(
      "b: the compaction failed (the moderator asked). Its context stays as it was.",
    );
    const restarted = {
      type: "restarted",
      member: B.id,
      reason: "handoff",
      trigger: "moderator",
    } as const;
    expect(partsText(eventParts(restarted, members, time))).toBe(
      "b restarted with a handoff note (the moderator asked).",
    );
  });
});
