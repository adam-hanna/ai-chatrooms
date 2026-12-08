import { describe, expect, test } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import { HUMAN, member, message } from "../../state/testing";
import { announcement, recipientNames } from "./describe";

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
