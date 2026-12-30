// The reducer of the agent view (#459, docs/design-agent-view.md,
// section 4.2).

import { describe, expect, test } from "vitest";
import { activity, turn } from "../../state/testing";
import {
  type HistoryAction,
  type HistoryState,
  initialHistoryState,
  isMark,
  joins,
  LIVE_LIMIT,
  lastIdx,
  placeMarks,
  reduceHistory,
} from "./state";
import { header, MEMBER_ID, roomEvent, row, textRow, thinkingRow } from "./testing";

function run(actions: HistoryAction[], from = initialHistoryState(MEMBER_ID)): HistoryState {
  return actions.reduce(reduceHistory, from);
}

const loaded = (turns = [turn("t1", { events: [textRow(0, "a")] })]): HistoryState =>
  run([
    { type: "header", header: header() },
    { type: "page", turns, fromStart: true, replace: true, seq: 0 },
  ]);

const text = (turnId: string, value: string) =>
  ({ type: "activity", activity: activity(MEMBER_ID, "text", { turnId, text: value }) }) as const;

/** The newest live tail. */
function tailOf(state: HistoryState) {
  const tail = state.liveTails.at(-1);
  if (tail === undefined) return null;
  return { turnId: tail.turnId, text: tail.text, sealed: tail.sealedAt !== null };
}

describe("the live tail", () => {
  test("grows with the text activities of the running turn", () => {
    const state = run(
      [text("t2", "Hello"), text("t2", ", world")],
      loaded([turn("t2", { endedAt: null, state: "running" })]),
    );
    expect(tailOf(state)).toEqual({ turnId: "t2", text: "Hello, world", sealed: false });
  });

  test("starts again for another turn, and clears at turn_started", () => {
    let state = run([text("t2", "a"), text("t3", "b")], loaded([]));
    expect(tailOf(state)).toEqual({ turnId: "t3", text: "b", sealed: false });
    state = reduceHistory(state, {
      type: "activity",
      activity: activity(MEMBER_ID, "turn_started", { turnId: "t4" }),
    });
    expect(tailOf(state)).toBeNull();
  });

  test("clears when a read gives a new text row of its turn", () => {
    // The last row is no text row: the next text activity is new text.
    const running = turn("t2", {
      endedAt: null,
      state: "running",
      events: [row(0, "tool_result", { id: "c0", ok: true, summary: "" })],
    });
    let state = run([text("t2", "partial")], loaded([running]));
    // A tool call row is no text row: the tail stays.
    state = reduceHistory(state, {
      type: "turn",
      turn: { ...running, events: [row(1, "tool_call", { id: "c1", name: "Bash", input: {} })] },
      seq: 0,
    });
    expect(tailOf(state)?.text).toBe("partial");
    state = reduceHistory(state, {
      type: "turn",
      turn: { ...running, events: [textRow(2, "partial and more")] },
      seq: 0,
    });
    expect(tailOf(state)).toBeNull();
    expect(state.turns[0]?.events.map((event) => event.idx)).toEqual([0, 1, 2]);
  });

  test("clears when its turn ended", () => {
    const running = turn("t2", { endedAt: null, state: "running" });
    let state = run([text("t2", "x")], loaded([running]));
    state = reduceHistory(state, {
      type: "turn",
      turn: { ...running, endedAt: 9, state: "completed" },
      seq: 0,
    });
    expect(tailOf(state)).toBeNull();
    // A late text activity of an ended turn makes no tail.
    expect(tailOf(reduceHistory(state, text("t2", "late")))).toBeNull();
  });

  test("ignores the activity of another member", () => {
    const state = reduceHistory(loaded(), {
      type: "activity",
      activity: activity("m2", "text", { turnId: "t1", text: "x" }),
    });
    expect(tailOf(state)).toBeNull();
  });
});

// Review P3-3 of PR #470: the races of the live tail and the stored rows.
describe("the live tail and the stored text rows", () => {
  test("after the first page, a turn whose last row is text drops its late text", () => {
    const stored = turn("t2", { endedAt: null, state: "running", events: [textRow(0, "Hello")] });
    const state = run([text("t2", "lo")], loaded([stored]));
    expect(state.storedPart?.turnId ?? null).toBe("t2");
    expect(tailOf(state)).toBeNull();
  });

  const running = turn("t2", {
    endedAt: null,
    state: "running",
    events: [row(0, "tool_result", { id: "c0", ok: true, summary: "" })],
  });
  const other = (kind: "tool_call" | "tool_result") =>
    ({ type: "activity", activity: activity(MEMBER_ID, kind, { turnId: "t2" }) }) as const;
  const read = (events: ReturnType<typeof row>[], seq: number): HistoryAction => ({
    type: "turn",
    turn: { ...running, events },
    seq,
  });

  test("a read that stores the text before its last activity drops that late activity", () => {
    let state = run([text("t2", "Hello")], loaded([running]));
    // The read gives the text row first, then the last joined text comes.
    state = reduceHistory(state, read([textRow(1, "Hello, world")], state.activitySeq));
    expect(tailOf(state)).toBeNull();
    expect(state.storedPart?.turnId ?? null).toBe("t2");
    state = reduceHistory(state, text("t2", ", world"));
    expect(tailOf(state)).toBeNull();
    // The activity of the tool call ends the part: new text makes a tail again.
    state = run([other("tool_call"), text("t2", "Next")], state);
    expect(state.storedPart?.turnId ?? null).toBeNull();
    expect(tailOf(state)).toEqual({ turnId: "t2", text: "Next", sealed: false });
  });

  test("an activity of another kind seals the tail, and the next text starts a new tail", () => {
    let state = run([text("t2", "part one"), other("tool_call")], loaded([running]));
    expect(tailOf(state)).toEqual({ turnId: "t2", text: "part one", sealed: true });
    state = reduceHistory(state, text("t2", "part two"));
    expect(tailOf(state)).toEqual({ turnId: "t2", text: "part two", sealed: false });
  });

  test("a read of an older part keeps the text of the part that streams now", () => {
    let state = run(
      [text("t2", "one"), other("tool_call"), other("tool_result"), text("t2", "two")],
      loaded([running]),
    );
    state = reduceHistory(
      state,
      read(
        [
          textRow(1, "one"),
          row(2, "tool_call", { id: "c", name: "Bash", input: {} }),
          row(3, "tool_result", { id: "c", ok: true, summary: "" }),
        ],
        state.activitySeq,
      ),
    );
    expect(tailOf(state)).toEqual({ turnId: "t2", text: "two", sealed: false });
    expect(state.storedPart?.turnId ?? null).toBeNull();
  });

  test("a read that an activity passed does not clear the open tail or drop text", () => {
    let state = run([text("t2", "one")], loaded([running]));
    const seq = state.activitySeq;
    // The read starts; then the tool call and the next text come.
    state = run([other("tool_call"), text("t2", "two")], state);
    state = reduceHistory(state, read([textRow(1, "one")], seq));
    expect(tailOf(state)).toEqual({ turnId: "t2", text: "two", sealed: false });
    expect(state.storedPart?.turnId ?? null).toBeNull();
    expect(tailOf(reduceHistory(state, text("t2", " more")))?.text).toBe("two more");
  });

  // Review P2-1 of PR #475, the Codex case: a preamble, then a plan. The
  // supervisor writes the text row and the plan row, then sends `plan`.
  test("the activity plan seals the tail, and the next text is not shown two times", () => {
    let state = run([text("t2", "I make a plan.")], loaded([running]));
    state = reduceHistory(state, {
      type: "activity",
      activity: activity(MEMBER_ID, "plan", { turnId: "t2" }),
    });
    expect(tailOf(state)).toEqual({ turnId: "t2", text: "I make a plan.", sealed: true });
    state = reduceHistory(
      state,
      read(
        [textRow(1, "I make a plan."), row(2, "plan", { explanation: null, steps: [] })],
        state.activitySeq,
      ),
    );
    expect(tailOf(state)).toBeNull();
    state = reduceHistory(state, text("t2", " Now I work."));
    expect(tailOf(state)).toEqual({ turnId: "t2", text: " Now I work.", sealed: false });
    // A read before the activity `plan` (the last row is the plan) gives the
    // text of the open tail: the tail clears, and its late text is dropped.
    let early = run([text("t2", "Before.")], loaded([running]));
    early = reduceHistory(
      early,
      read(
        [textRow(1, "Before."), row(2, "plan", { explanation: null, steps: [] })],
        early.activitySeq,
      ),
    );
    expect(tailOf(early)).toBeNull();
    early = run(
      [
        text("t2", "ore."),
        { type: "activity", activity: activity(MEMBER_ID, "plan", { turnId: "t2" }) },
        text("t2", "After."),
      ],
      early,
    );
    expect(tailOf(early)).toEqual({ turnId: "t2", text: "After.", sealed: false });
  });

  // Review P2-1 of PR #475, the Claude case: the text of a subagent is no
  // text of the agent. It does not clear the tail or drop the next text.
  test("a text row with parent does not clear the tail or drop the text of the agent", () => {
    let state = run([text("t2", "A")], loaded([running]));
    state = reduceHistory(
      state,
      read([row(1, "text", { text: "S", parent: "toolu_1" })], state.activitySeq),
    );
    expect(tailOf(state)).toEqual({ turnId: "t2", text: "A", sealed: false });
    expect(state.storedPart?.turnId ?? null).toBeNull();
    state = reduceHistory(state, text("t2", " B"));
    expect(tailOf(state)).toEqual({ turnId: "t2", text: "A B", sealed: false });
    // A sealed tail does not clear at a text row of a subagent either.
    let sealed = run([text("t2", "one"), other("tool_call")], loaded([running]));
    sealed = reduceHistory(
      sealed,
      // The read started before the tool call.
      read([row(1, "text", { text: "S", parent: "toolu_1" })], 0),
    );
    expect(tailOf(sealed)).toEqual({ turnId: "t2", text: "one", sealed: true });
    // The text row of the agent before a subagent row is the last text row.
    let stored = run([text("t2", "A")], loaded([running]));
    stored = reduceHistory(
      stored,
      read([textRow(1, "A"), row(2, "text", { text: "S", parent: "toolu_1" })], stored.activitySeq),
    );
    expect(tailOf(stored)).toBeNull();
    expect(stored.storedPart?.turnId ?? null).toBe("t2");
  });

  test("a sealed tail clears at a new text row also when other rows follow it", () => {
    let state = run([text("t2", "one"), other("tool_call")], loaded([running]));
    state = reduceHistory(
      state,
      read([textRow(1, "one"), row(2, "tool_call", { id: "c", name: "Bash", input: {} })], 0),
    );
    expect(tailOf(state)).toBeNull();
  });
});

// #490: the thinking summary streams as the text does.
describe("the live thinking", () => {
  const running = turn("t2", { endedAt: null, state: "running", events: [] });
  const thinking = (value: string) =>
    ({
      type: "activity",
      activity: activity(MEMBER_ID, "thinking", { turnId: "t2", text: value }),
    }) as const;
  const toolCall = {
    type: "activity",
    activity: activity(MEMBER_ID, "tool_call", { turnId: "t2" }),
  } as const;
  const read = (events: ReturnType<typeof row>[], seq: number): HistoryAction => ({
    type: "turn",
    turn: { ...running, events },
    seq,
  });
  const shown = (state: HistoryState) =>
    state.liveTails.map((tail) => [tail.kind, tail.text, tail.sealedAt !== null]);

  test("the text ends the thinking, and both show until the row of the thinking comes", () => {
    let state = run([thinking("I look "), thinking("first."), text("t2", "I ")], loaded([running]));
    expect(shown(state)).toEqual([
      ["thinking", "I look first.", true],
      ["text", "I ", false],
    ]);
    // The change is the end of a part: a read that started before it is old.
    expect(state.activitySeq).toBe(1);
    state = reduceHistory(state, read([thinkingRow(0, "I look first.")], 1));
    expect(shown(state)).toEqual([["text", "I ", false]]);
    state = reduceHistory(state, text("t2", "start."));
    expect(shown(state)).toEqual([["text", "I start.", false]]);
  });

  test("a read that started before the end of the thinking and has no row keeps it", () => {
    const state = run([thinking("I look."), text("t2", "I "), read([], 0)], loaded([running]));
    expect(shown(state)).toEqual([
      ["thinking", "I look.", true],
      ["text", "I ", false],
    ]);
    // A read that started after the end has the row, also when the live text had a gap.
    expect(
      shown(reduceHistory(state, read([thinkingRow(0, "I had a long look.")], state.activitySeq))),
    ).toEqual([["text", "I ", false]]);
  });

  test("the late thinking after its stored row is dropped, and the next thinking shows", () => {
    let state = run([thinking("I look")], loaded([running]));
    state = reduceHistory(state, read([thinkingRow(0, "I look first.")], state.activitySeq));
    state = reduceHistory(state, thinking(" first."));
    expect(shown(state)).toEqual([]);
    state = run([toolCall, thinking("Now I plan.")], state);
    expect(shown(state)).toEqual([["thinking", "Now I plan.", false]]);
  });

  test("a stored text row does not drop the thinking after it, and has no share in its tail", () => {
    let state = run([text("t2", "Done.")], loaded([running]));
    state = reduceHistory(state, read([textRow(0, "Done.")], state.activitySeq));
    state = reduceHistory(state, thinking("Done. Is it?"));
    expect(shown(state)).toEqual([["thinking", "Done. Is it?", false]]);
    // An old text row with the same words is no row of the thinking.
    state = run([thinking("One."), read([textRow(0, "One.")], 0)], loaded([running]));
    expect(shown(state)).toEqual([["thinking", "One.", false]]);
  });

  test("a summary with no visible character leaves with no row", () => {
    const state = run([thinking("\n "), text("t2", "I start.")], loaded([running]));
    expect(shown(state)).toEqual([["text", "I start.", false]]);
  });

  test("above the limit, the oldest live text leaves the view with its count, and nothing else", () => {
    const part = "0123456789abcdef".repeat(4096);
    let state = loaded([running]);
    let all = "";
    for (let index = 0; index < 40; index += 1) {
      state = reduceHistory(state, thinking(part));
      all += part;
      const tail = state.liveTails[0];
      expect(tail?.text.length).toBeLessThanOrEqual(LIVE_LIMIT);
      expect(all.slice(tail?.skipped)).toBe(tail?.text);
    }
    // The parts that wait for their rows count too.
    state = reduceHistory(state, text("t2", part.repeat(3)));
    const total = state.liveTails.reduce((sum, tail) => sum + tail.text.length, 0);
    expect(total).toBeLessThanOrEqual(LIVE_LIMIT);
    expect(state.liveTails.map((tail) => tail.text.length + tail.skipped)).toEqual([
      all.length,
      3 * part.length,
    ]);
    // The row still ends the sealed part.
    state = reduceHistory(state, read([thinkingRow(0, all)], 0));
    expect(state.liveTails.map((tail) => tail.kind)).toEqual(["text"]);
  });

  test("the cut of the live text is not in the middle of a character", () => {
    const state = run([thinking(`a${"😀".repeat(LIVE_LIMIT / 2)}`)], loaded([running]));
    const tail = state.liveTails[0];
    expect(tail?.text.startsWith("😀")).toBe(true);
    expect((tail?.text.length ?? 0) + (tail?.skipped ?? 0)).toBe(LIVE_LIMIT + 1);
  });
});

// Review P2-1 of PR #470: a merge that changes nothing keeps the state.
describe("a merge that changes nothing", () => {
  test("gives the same state for a page, a replacing page and a turn read", () => {
    const turns = [
      turn("t1", { events: [textRow(0, "a")] }),
      turn("t2", { events: [textRow(0, "b")] }),
    ];
    const state = loaded(turns);
    const copy = () =>
      turns.map((item) => ({ ...item, events: item.events.map((e) => ({ ...e })) }));
    expect(
      reduceHistory(state, {
        type: "page",
        turns: copy(),
        fromStart: true,
        replace: false,
        seq: 0,
      }),
    ).toBe(state);
    expect(
      reduceHistory(state, {
        type: "page",
        turns: copy(),
        fromStart: true,
        replace: true,
        seq: 0,
      }),
    ).toBe(state);
    expect(
      reduceHistory(state, { type: "turn", turn: { ...turn("t2"), events: [] }, seq: 0 }),
    ).toBe(state);
  });

  test("a turn that changes gets a new object, and the other turns keep theirs", () => {
    const state = loaded([turn("t1"), turn("t2", { endedAt: null, state: "running" })]);
    const next = reduceHistory(state, {
      type: "turn",
      turn: turn("t2", { events: [textRow(0, "x")] }),
      seq: 0,
    });
    expect(next.turns[0]).toBe(state.turns[0]);
    expect(next.turns[1]).not.toBe(state.turns[1]);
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
          seq: 0,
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
    expect(reduceHistory(state, { type: "turn", turn: turn("t9"), seq: 0 })).toBe(state);
  });

  test("older turns go first, only before the same first turn", () => {
    const state = loaded([turn("t3")]);
    const older = reduceHistory(state, {
      type: "older",
      turns: [turn("t1"), turn("t2")],
      before: "t3",
      fromStart: true,
    });
    expect(older.turns.map((item) => item.id)).toEqual(["t1", "t2", "t3"]);
    // An answer for another first turn is old: it changes nothing.
    expect(
      reduceHistory(older, {
        type: "older",
        turns: [turn("t0")],
        before: "t3",
        fromStart: true,
      }),
    ).toBe(older);
  });

  test("joins: a short page, or a page whose oldest turn the list has", () => {
    const list = [turn("t1"), turn("t2")];
    expect(joins([], [turn("x")], 2)).toBe(true);
    // Review P3-4 of PR #470: a full page does not join an empty list.
    expect(joins([], [turn("x")], 1)).toBe(false);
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
    let state = reduceHistory(loaded(), { type: "follow", follow: false });
    state = reduceHistory(state, {
      type: "page",
      turns: [
        turn("t1", { events: [textRow(0, "a"), textRow(1, "b")] }),
        turn("t2", { events: [textRow(0, "c")] }),
      ],
      fromStart: true,
      replace: false,
      seq: 0,
    });
    expect(state.unseen).toBe(2);
    expect(state.follow).toBe(false);
    state = reduceHistory(state, { type: "follow", follow: true });
    expect(state.unseen).toBe(0);
    expect(state.follow).toBe(true);
  });

  test("rows that come while follow is on do not count", () => {
    const state = reduceHistory(loaded(), {
      type: "turn",
      turn: turn("t1", { events: [textRow(1, "b")] }),
      seq: 0,
    });
    expect(state.unseen).toBe(0);
  });
});

describe("the place of the marks", () => {
  const mark = (id: number, at: number) =>
    roomEvent(id, at, { type: "restart_failed", member: MEMBER_ID });

  test("each mark goes after the last turn that started at or before it", () => {
    const list = [turn("t1", { startedAt: 10 }), turn("t2", { startedAt: 20 })];
    const placed = placeMarks(list, [mark(3, 25), mark(1, 10), mark(2, 19)], false);
    expect(placed.after.get("t1")?.map((item) => item.id)).toEqual([1, 2]);
    expect(placed.after.get("t2")?.map((item) => item.id)).toEqual([3]);
    expect(placed.before).toEqual([]);
  });

  test("a mark before the first turn shows only when the list starts with the first turn", () => {
    const list = [turn("t1", { startedAt: 10 })];
    expect(placeMarks(list, [mark(1, 5)], false).before).toEqual([]);
    expect(placeMarks(list, [mark(1, 5)], true).before.map((item) => item.id)).toEqual([1]);
    expect(placeMarks([], [mark(1, 5)], false).before.map((item) => item.id)).toEqual([1]);
  });

  test("only the marks of the member and of its kinds", () => {
    expect(isMark(mark(1, 1), MEMBER_ID)).toBe(true);
    expect(isMark(mark(1, 1), "m2")).toBe(false);
    expect(isMark(roomEvent(2, 1, { type: "member_edited", member: MEMBER_ID }), MEMBER_ID)).toBe(
      false,
    );
  });
});

describe("#515: lost activities", () => {
  const running = () => loaded([turn("t2", { endedAt: null, state: "running", events: [] })]);
  const lost = (kind: "text" | "thinking" | "tool_call", count = 2) =>
    ({
      type: "activity",
      activity: activity(MEMBER_ID, kind, { turnId: "t2", text: null, lost: count }),
    }) as const;
  const whole = (value: string) =>
    ({
      type: "activity",
      activity: activity(MEMBER_ID, "text", { turnId: "t2", text: value, whole: true }),
    }) as const;
  const gaps = (state: HistoryState) =>
    state.liveTails.map((tail) => ({
      text: tail.text,
      gap: tail.gap,
      sealed: tail.sealedAt !== null,
    }));

  test("a loss in the open part marks it, and the whole part takes its place and its gap", () => {
    let state = run([text("t2", "a "), lost("text"), text("t2", "d")], running());
    // "b c " did not arrive: the tail says so.
    expect(gaps(state)).toEqual([{ text: "a d", gap: true, sealed: false }]);
    state = reduceHistory(state, whole("a b c d"));
    expect(gaps(state)).toEqual([{ text: "a b c d", gap: false, sealed: false }]);
  });

  test("a lost start of a part shows an empty tail with its words until the part comes", () => {
    let state = run([lost("text", 1)], running());
    expect(gaps(state)).toEqual([{ text: "", gap: true, sealed: false }]);
    state = run([text("t2", "c"), whole("b c")], state);
    expect(gaps(state)).toEqual([{ text: "b c", gap: false, sealed: false }]);
  });

  test("a lost start of a part of the other kind seals the open tail, which can miss its end", () => {
    const state = run([text("t2", "a"), lost("thinking", 1)], running());
    // The lost activities can hold the end of "a": both tails have the words.
    expect(state.liveTails.map((tail) => [tail.kind, tail.gap, tail.sealedAt !== null])).toEqual([
      ["text", true, true],
      ["thinking", true, false],
    ]);
  });

  test("a lost row signal seals the tail and marks it until a read gives its row", () => {
    let state = run([text("t2", "a"), lost("tool_call", 3)], running());
    expect(gaps(state)).toEqual([{ text: "a", gap: true, sealed: true }]);
    state = reduceHistory(state, {
      type: "turn",
      turn: turn("t2", {
        endedAt: null,
        state: "running",
        events: [textRow(0, "a b"), row(1, "tool_call", { id: "c", name: "Bash", input: {} })],
      }),
      seq: state.activitySeq,
    });
    expect(state.liveTails).toEqual([]);
  });

  test("an empty tail of a lost start is not cleared by an older row of its kind", () => {
    let state = run([lost("text", 1)], running());
    state = reduceHistory(state, {
      type: "turn",
      turn: turn("t2", {
        endedAt: null,
        state: "running",
        events: [textRow(0, "older"), row(1, "tool_call", { id: "c", name: "Bash", input: {} })],
      }),
      seq: state.activitySeq,
    });
    expect(gaps(state)).toEqual([{ text: "", gap: true, sealed: false }]);
  });

  test("a loss in an ended turn or in a stored part changes nothing", () => {
    const ended = loaded([turn("t2", { events: [textRow(0, "a")] })]);
    expect(run([lost("text")], ended).liveTails).toEqual([]);
    // A read gave the row of the open part: its late activities are dropped.
    let stored = run([text("t2", "a")], running());
    stored = reduceHistory(stored, {
      type: "turn",
      turn: turn("t2", { endedAt: null, state: "running", events: [textRow(0, "a")] }),
      seq: stored.activitySeq,
    });
    expect(stored.storedPart).toEqual({ turnId: "t2", kind: "text" });
    expect(stored.liveTails).toEqual([]);
    expect(run([lost("text")], stored).liveTails).toEqual([]);
  });
});
