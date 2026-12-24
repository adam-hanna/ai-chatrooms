// The reducer of the agent window (#459, docs/design-agent-view.md,
// section 4.2).

import { describe, expect, test } from "vitest";
import { activity, member, ROOM_ID, summary, turn } from "../../state/testing";
import { windowRoot } from "./root";
import {
  type AgentWindowAction,
  type AgentWindowState,
  initialAgentWindowState,
  joins,
  lastIdx,
  reduceAgentWindow,
} from "./state";
import { header, MEMBER_ID, row, textRow } from "./testing";

function run(
  actions: AgentWindowAction[],
  from = initialAgentWindowState(MEMBER_ID),
): AgentWindowState {
  return actions.reduce(reduceAgentWindow, from);
}

const loaded = (turns = [turn("t1", { events: [textRow(0, "a")] })]): AgentWindowState =>
  run([
    { type: "header", header: header() },
    { type: "page", turns, fromStart: true, replace: true },
  ]);

const text = (turnId: string, value: string) =>
  ({ type: "activity", activity: activity(MEMBER_ID, "text", { turnId, text: value }) }) as const;

describe("the live tail", () => {
  test("grows with the text activities of the running turn", () => {
    const state = run(
      [text("t2", "Hello"), text("t2", ", world")],
      loaded([turn("t2", { endedAt: null, state: "running" })]),
    );
    expect(state.liveTail).toEqual({ turnId: "t2", text: "Hello, world" });
  });

  test("starts again for another turn, and clears at turn_started", () => {
    let state = run([text("t2", "a"), text("t3", "b")], loaded([]));
    expect(state.liveTail).toEqual({ turnId: "t3", text: "b" });
    state = reduceAgentWindow(state, {
      type: "activity",
      activity: activity(MEMBER_ID, "turn_started", { turnId: "t4" }),
    });
    expect(state.liveTail).toBeNull();
  });

  test("clears when a read gives a new text row of its turn", () => {
    const running = turn("t2", { endedAt: null, state: "running", events: [textRow(0, "a")] });
    let state = run([text("t2", "partial")], loaded([running]));
    // A tool call row is no text row: the tail stays.
    state = reduceAgentWindow(state, {
      type: "turn",
      turn: { ...running, events: [row(1, "tool_call", { id: "c1", name: "Bash", input: {} })] },
    });
    expect(state.liveTail?.text).toBe("partial");
    state = reduceAgentWindow(state, {
      type: "turn",
      turn: { ...running, events: [textRow(2, "partial and more")] },
    });
    expect(state.liveTail).toBeNull();
    expect(state.turns[0]?.events.map((event) => event.idx)).toEqual([0, 1, 2]);
  });

  test("clears when its turn ended", () => {
    const running = turn("t2", { endedAt: null, state: "running" });
    let state = run([text("t2", "x")], loaded([running]));
    state = reduceAgentWindow(state, {
      type: "turn",
      turn: { ...running, endedAt: 9, state: "completed" },
    });
    expect(state.liveTail).toBeNull();
    // A late text activity of an ended turn makes no tail.
    expect(reduceAgentWindow(state, text("t2", "late")).liveTail).toBeNull();
  });

  test("ignores the activity of another member", () => {
    const state = reduceAgentWindow(loaded(), {
      type: "activity",
      activity: activity("m2", "text", { turnId: "t1", text: "x" }),
    });
    expect(state.liveTail).toBeNull();
  });
});

describe("the merge", () => {
  test("a page of the newest turns replaces a turn with the same ID and adds new ones at the end", () => {
    const state = run(
      [
        {
          type: "page",
          turns: [
            turn("t2", { state: "interrupted", events: [textRow(0, "b"), textRow(1, "c")] }),
            turn("t3"),
          ],
          fromStart: false,
          replace: false,
        },
      ],
      loaded([
        turn("t1"),
        turn("t2", { endedAt: null, state: "running", events: [textRow(0, "b")] }),
      ]),
    );
    expect(state.turns.map((item) => item.id)).toEqual(["t1", "t2", "t3"]);
    expect(state.turns[1]?.state).toBe("interrupted");
    expect(state.turns[1]?.events.map((event) => event.idx)).toEqual([0, 1]);
    // The merge keeps `fromStart`.
    expect(state.fromStart).toBe(true);
  });

  test("a turn read of a turn that the list does not have changes nothing", () => {
    const state = loaded();
    expect(reduceAgentWindow(state, { type: "turn", turn: turn("t9") })).toBe(state);
  });

  test("older turns go first, only before the same first turn", () => {
    const state = loaded([turn("t3")]);
    const older = reduceAgentWindow(state, {
      type: "older",
      turns: [turn("t1"), turn("t2")],
      before: "t3",
      fromStart: true,
    });
    expect(older.turns.map((item) => item.id)).toEqual(["t1", "t2", "t3"]);
    // An answer for another first turn is old: it changes nothing.
    expect(
      reduceAgentWindow(older, {
        type: "older",
        turns: [turn("t0")],
        before: "t3",
        fromStart: true,
      }),
    ).toBe(older);
  });

  test("joins: an empty list, a short page, or a page whose oldest turn the list has", () => {
    const list = [turn("t1"), turn("t2")];
    expect(joins([], [turn("x")], 1)).toBe(true);
    expect(joins(list, [turn("x")], 5)).toBe(true);
    expect(joins(list, [turn("t2"), turn("t3")], 2)).toBe(true);
    expect(joins(list, [turn("t3"), turn("t4")], 2)).toBe(false);
  });

  test("lastIdx is the largest row index, or null", () => {
    expect(lastIdx(turn("t1"))).toBeNull();
    expect(lastIdx(turn("t1", { events: [textRow(3, "a"), textRow(1, "b")] }))).toBe(3);
  });
});

describe("follow and unseen rows", () => {
  test("rows that come while follow is off count, and follow on clears the count", () => {
    let state = reduceAgentWindow(loaded(), { type: "follow", follow: false });
    state = reduceAgentWindow(state, {
      type: "page",
      turns: [
        turn("t1", { events: [textRow(0, "a"), textRow(1, "b")] }),
        turn("t2", { events: [textRow(0, "c")] }),
      ],
      fromStart: true,
      replace: false,
    });
    expect(state.unseen).toBe(2);
    expect(state.follow).toBe(false);
    state = reduceAgentWindow(state, { type: "follow", follow: true });
    expect(state.unseen).toBe(0);
    expect(state.follow).toBe(true);
  });

  test("rows that come while follow is on do not count", () => {
    const state = reduceAgentWindow(loaded(), {
      type: "turn",
      turn: turn("t1", { events: [textRow(1, "b")] }),
    });
    expect(state.unseen).toBe(0);
  });
});

describe("the header and the gone states", () => {
  test("room://changed of the room updates the room state", () => {
    const state = reduceAgentWindow(loaded(), {
      type: "room",
      room: summary({ id: ROOM_ID, name: "New name", state: "closed" }),
    });
    expect(state.header?.roomState).toBe("closed");
    expect(state.header?.roomName).toBe("New name");
  });

  test("a removed member gives `removed`, and a deleted room wins", () => {
    let state = reduceAgentWindow(loaded(), {
      type: "member",
      member: member(MEMBER_ID, { removed: true }),
    });
    expect(state.gone).toBe("removed");
    state = reduceAgentWindow(state, { type: "roomDeleted" });
    expect(state.gone).toBe("roomDeleted");
    state = reduceAgentWindow(state, { type: "member", member: member(MEMBER_ID) });
    expect(state.gone).toBe("roomDeleted");
  });

  test("a header of a removed member gives `removed`", () => {
    const state = reduceAgentWindow(initialAgentWindowState(MEMBER_ID), {
      type: "header",
      header: header({ member: member(MEMBER_ID, { removed: true }) }),
    });
    expect(state.gone).toBe("removed");
  });
});

describe("the root by label", () => {
  test("main, an agent window, and each other label", () => {
    expect(windowRoot("main")).toEqual({ kind: "main" });
    expect(windowRoot("agent-0193f0c2-7a1b")).toEqual({ kind: "agent", memberId: "0193f0c2-7a1b" });
    for (const label of ["", "agent-", "agent-a:b", "agent-a/b", "agent-a_b", "Main", "other"]) {
      expect(windowRoot(label)).toEqual({ kind: "unknown", label });
    }
  });
});
