// The meter and the action rules of a member card (docs/design-m3.md,
// sections 8.1, 8.2, 10 and 13.4).

import { describe, expect, test } from "vitest";
import type { CapabilityView } from "../../bindings/CapabilityView";
import type { MemberState } from "../../bindings/MemberState";
import { HUMAN, member, provider } from "../../state/testing";
import {
  contextActions,
  meterStale,
  meterText,
  meterView,
  queuedLabel,
  queuedWhen,
  STALE_NOTE,
  tokensText,
} from "./contextText";

const ALL_ON: CapabilityView = {
  compact: true,
  compactKeep: true,
  setModelLive: true,
  contextUsage: true,
  permissionRequests: true,
  listSessions: true,
  interrupt: true,
  steer: false,
};
const ALL_OFF = provider("x").capabilities;

const STATES: MemberState[] = [
  "starting",
  "idle",
  "running",
  "needs_approval",
  "compacting",
  "held",
  "error",
  "stopped",
];

describe("tokensText", () => {
  test.each([
    [0, "0"],
    [950, "950"],
    [1000, "1k"],
    [1500, "1.5k"],
    [41_234, "41k"],
    [182_000, "182k"],
    [1_000_000, "1M"],
    [1_250_000, "1.3M"],
    [-1, "?"],
    [Number.NaN, "?"],
  ])("%d gives %s", (tokens, text) => {
    expect(tokensText(tokens)).toBe(text);
  });
});

describe("the meter", () => {
  const report = { tokens: 150_000, window: 200_000, stale: false, at: 1 };

  test("percent and tokens with a window", () => {
    const view = meterView(member("impl", { context: report }), ALL_ON);
    expect(view).toEqual({
      kind: "percent",
      tokens: 150_000,
      window: 200_000,
      percent: 75,
      stale: false,
    });
    expect(meterText(view)).toBe("75% (150k of 200k tokens)");
  });

  test("tokens and no percent with no window", () => {
    const view = meterView(member("impl", { context: { ...report, window: null } }), ALL_ON);
    expect(meterText(view)).toBe("150k tokens");
    expect(view.kind).toBe("tokens");
  });

  test("a window of 0 gives no percent", () => {
    const view = meterView(member("impl", { context: { ...report, window: 0 } }), ALL_ON);
    expect(view.kind).toBe("tokens");
  });

  test("not reported with no report, and when the provider does not report", () => {
    expect(meterText(meterView(member("impl"), ALL_ON))).toBe("Not reported");
    expect(meterText(meterView(member("impl", { context: report }), ALL_OFF))).toBe("Not reported");
  });

  test("an unknown provider shows the report of the core", () => {
    expect(meterView(member("impl", { context: report }), null).kind).toBe("percent");
  });

  test("stale after a compaction: the old value, marked as old (#458)", () => {
    const stale = { ...report, tokens: 164_000, stale: true };
    const view = meterView(member("impl", { context: stale }), ALL_ON);
    expect(view).toMatchObject({ kind: "percent", percent: 82, stale: true });
    expect(meterStale(view)).toBe(true);
    expect(meterText(view)).toBe("Compacted. Was 82% (164k tokens).");
    const tokens = meterView(member("impl", { context: { ...stale, window: null } }), ALL_ON);
    expect(tokens.kind).toBe("tokens");
    expect(meterStale(tokens)).toBe(true);
    expect(meterText(tokens)).toBe("Compacted. Was 164k tokens.");
    expect(STALE_NOTE).toBe("The new value comes with the next report of the agent.");
  });

  test("a value that is not stale is the current value", () => {
    const view = meterView(member("impl", { context: report }), ALL_ON);
    expect(meterStale(view)).toBe(false);
    expect(meterStale(meterView(member("impl"), ALL_ON))).toBe(false);
  });

  test("more tokens than the window give a percent above 100", () => {
    const view = meterView(member("impl", { context: { ...report, tokens: 210_000 } }), ALL_ON);
    expect(meterText(view)).toBe("105% (210k of 200k tokens)");
  });
});

describe("the queued request", () => {
  test("labels", () => {
    expect(queuedLabel("compact")).toBe("Compaction queued");
    expect(queuedLabel("restart")).toBe("Restart with handoff queued");
  });

  test("when it runs", () => {
    expect(queuedWhen(member("a", { state: "running" }))).toBe("runs after the current turn");
    expect(queuedWhen(member("a", { state: "needs_approval" }))).toBe(
      "runs after the current turn",
    );
    expect(
      queuedWhen(member("a", { state: "held", hold: { reason: "room_paused", until: null } })),
    ).toBe("runs when the room resumes");
    expect(
      queuedWhen(member("a", { state: "held", hold: { reason: "rate_limited", until: 5 } })),
    ).toBe("runs after the rate limit");
    expect(
      queuedWhen(member("a", { state: "held", hold: { reason: "turn_limit", until: 5 } })),
    ).toBe("runs when the agent is ready");
    expect(queuedWhen(member("a", { state: "idle" }))).toBeNull();
  });
});

describe("the actions", () => {
  test.each(STATES)("in %s", (state) => {
    const actions = contextActions(member("impl", { state }), ALL_ON, false);
    const context = ["idle", "running", "needs_approval", "held"].includes(state);
    expect(actions).toEqual({
      compact: context,
      restart: context,
      stopTurn: state === "running" || state === "needs_approval",
      startFresh: state === "error",
      edit: true,
    });
  });

  test("each capability off hides its action", () => {
    for (const state of ["running", "needs_approval"] as const) {
      const actions = contextActions(member("impl", { state }), ALL_OFF, false);
      expect(actions.compact).toBe(false);
      expect(actions.stopTurn).toBe(false);
      // Restart with handoff needs no capability.
      expect(actions.restart).toBe(true);
    }
  });

  test("an unknown provider shows no action that needs a capability", () => {
    const actions = contextActions(member("impl", { state: "running" }), null, false);
    expect(actions).toMatchObject({ compact: false, stopTurn: false, restart: true });
  });

  test("a closed room, a removed member and the human have no action", () => {
    const none = {
      compact: false,
      restart: false,
      stopTurn: false,
      startFresh: false,
      edit: false,
    };
    expect(contextActions(member("impl", { state: "running" }), ALL_ON, true)).toEqual(none);
    expect(contextActions(member("impl", { removed: true }), ALL_ON, false)).toEqual(none);
    expect(contextActions(HUMAN, ALL_ON, false)).toEqual(none);
  });
});
