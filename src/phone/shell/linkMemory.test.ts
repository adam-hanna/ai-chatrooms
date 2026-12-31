// The memory of a link that is not connected (review of PR #626, P1-A).

import { describe, expect, test } from "vitest";
import type { LinkState } from "../../bindings/LinkState";
import { hintFrom, NO_MEMORY, nextMemory } from "./linkMemory";

const UNREACHABLE: LinkState = { kind: "retrying", reason: { kind: "unreachable" }, nextTryAt: 0 };
const UPDATE: LinkState = {
  kind: "retrying",
  reason: { kind: "stopping", update: true },
  nextTryAt: 0,
};
const CONNECTING: LinkState = { kind: "connecting" };

describe("nextMemory", () => {
  test("connecting keeps the memory, connected ends it", () => {
    const memory = nextMemory(NO_MEMORY, UNREACHABLE, 1_000);
    expect(nextMemory(memory, CONNECTING, 5_000)).toBe(memory);
    expect(nextMemory(memory, null, 5_000)).toBe(memory);
    expect(nextMemory(memory, { kind: "connected", relayed: false }, 6_000)).toBe(NO_MEMORY);
  });

  test("the same reason keeps its time, also when the link stops; another reason starts a new time", () => {
    const first = nextMemory(NO_MEMORY, UNREACHABLE, 1_000);
    expect(first.since).toBe(1_000);
    expect(nextMemory(first, UNREACHABLE, 31_000)).toBe(first);
    const stopped = nextMemory(first, { kind: "stopped", reason: { kind: "unreachable" } }, 61_000);
    expect(stopped).toEqual({ ...first, stopped: true });
    const offline = nextMemory(
      stopped,
      { kind: "retrying", reason: { kind: "offline" }, nextTryAt: 0 },
      70_000,
    );
    expect(offline).toEqual({
      reason: { kind: "offline" },
      stopped: false,
      since: 70_000,
    });
  });

  test("the hint comes 2 minutes after the computer stopped answering, and never with no network", () => {
    const after = nextMemory(nextMemory(NO_MEMORY, UPDATE, 0), UNREACHABLE, 5_000);
    expect(hintFrom(after, 120_000)).toBe(125_000);
    // No close for an update seen: the same hint (design 9.5).
    expect(hintFrom(nextMemory(NO_MEMORY, UNREACHABLE, 5_000), 120_000)).toBe(125_000);
    expect(hintFrom(nextMemory(NO_MEMORY, UPDATE, 0), 120_000)).toBeNull();
    const offline: LinkState = { kind: "retrying", reason: { kind: "offline" }, nextTryAt: 0 };
    expect(hintFrom(nextMemory(NO_MEMORY, offline, 0), 120_000)).toBeNull();
  });
});
