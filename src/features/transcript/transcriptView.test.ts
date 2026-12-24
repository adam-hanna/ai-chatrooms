// The rows of the transcript drawer (docs/design-m3.md, sections 7.5 and 13.4).

import { describe, expect, test } from "vitest";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import { turn } from "../../state/testing";
import {
  clip,
  clipEnd,
  headLines,
  MAX_SHOWN_TURNS,
  PLAN_STEP_LIMIT,
  PLAN_TEXT_LIMIT,
  permissionText,
  RESULT_HEAD_CHARS,
  RESULT_LIMIT,
  rowsOf,
  SUMMARY_LIMIT,
  TEXT_LIMIT,
  TOOL_INPUT_LIMIT,
  toolSummary,
  turnWindow,
  usageText,
} from "./transcriptView";

function event(idx: number, kind: TranscriptEvent["kind"], payload: unknown): TranscriptEvent {
  return { idx, kind, payload: typeof payload === "string" ? payload : JSON.stringify(payload) };
}

describe("clip", () => {
  test("keeps a short text", () => {
    expect(clip("abc", 5)).toEqual({ text: "abc", cut: 0 });
    expect(clipEnd("abc", 5)).toEqual({ text: "abc", cut: 0 });
  });

  test("cuts a long text and counts the rest", () => {
    expect(clip("abcdef", 4)).toEqual({ text: "abcd", cut: 2 });
    expect(clipEnd("abcdef", 4)).toEqual({ text: "cdef", cut: 2 });
  });

  test("never splits a surrogate pair", () => {
    expect(clip("ab😀c", 3)).toEqual({ text: "ab", cut: 3 });
    expect(clipEnd("a😀bc", 3)).toEqual({ text: "bc", cut: 3 });
  });
});

describe("rowsOf", () => {
  test("text, tool call with its result, permission and error, in idx order", () => {
    const rows = rowsOf([
      event(3, "permission", { approval: "a1", tool: "Bash", decision: "allowed", by: "human" }),
      event(0, "text", { text: "I start." }),
      event(1, "tool_call", { id: "c1", name: "Bash", input: { command: "ls" } }),
      event(2, "tool_result", { id: "c1", ok: true, summary: "file.txt" }),
      event(4, "error", { message: "late", kind: "other", recoverable: true }),
    ]);
    expect(rows.map((row) => row.kind)).toEqual(["text", "tool", "permission", "error"]);
    expect(rows[1]).toMatchObject({
      kind: "tool",
      name: "Bash",
      bus: false,
      result: { ok: true, summary: { text: "file.txt", cut: 0 } },
    });
    expect(rows[1]?.kind === "tool" && rows[1].input.text).toContain('"command": "ls"');
    expect(rows[2]).toMatchObject({ tool: "Bash", text: "allowed by you" });
    expect(rows[3]).toMatchObject({ text: { text: "late" } });
  });

  test("a bus tool is marked", () => {
    const rows = rowsOf([
      event(0, "tool_call", { id: "c", name: "mcp__room__send", input: { body: "hi" } }),
      event(1, "permission", {
        approval: null,
        tool: "mcp__room__send",
        decision: "allowed",
        by: "rule",
      }),
    ]);
    expect(rows[0]).toMatchObject({ kind: "tool", bus: true });
    expect(rows[1]).toMatchObject({ kind: "permission", bus: true });
  });

  test("a result with no call is a row of its own", () => {
    const rows = rowsOf([event(0, "tool_result", { id: "x", ok: false, summary: "no" })]);
    expect(rows).toEqual([
      { kind: "result", idx: 0, result: { ok: false, summary: { text: "no", cut: 0 } } },
    ]);
  });

  test("a payload that is not JSON shows as text", () => {
    const rows = rowsOf([event(0, "text", "not json <b>")]);
    expect(rows).toEqual([
      { kind: "other", idx: 0, label: "text", text: { text: "not json <b>", cut: 0 } },
    ]);
  });

  test("long texts are cut to their limits", () => {
    const long = "x".repeat(TEXT_LIMIT + 10);
    const rows = rowsOf([
      event(0, "text", { text: long }),
      event(1, "tool_call", {
        id: "c",
        name: "Write",
        input: { content: "y".repeat(TOOL_INPUT_LIMIT * 2) },
      }),
      event(2, "tool_result", { id: "c", ok: true, summary: "z".repeat(RESULT_LIMIT + 1) }),
    ]);
    expect(rows[0]).toMatchObject({ kind: "text", text: { cut: 10 } });
    const tool = rows[1];
    expect(tool?.kind === "tool" && tool.input.text.length).toBe(TOOL_INPUT_LIMIT);
    expect(tool?.kind === "tool" && tool.result?.summary.cut).toBe(1);
  });

  // #459, issue 5 (a): the drivers store 16 KiB of a result; all of it shows.
  test("a stored result of 16 KiB shows whole", () => {
    expect(RESULT_LIMIT).toBe(16 * 1024 + 64);
    const rows = rowsOf([
      event(0, "tool_call", { id: "c", name: "Bash", input: { command: "cat" } }),
      event(1, "tool_result", { id: "c", ok: true, summary: "r".repeat(16 * 1024) }),
    ]);
    const tool = rows[0];
    expect(tool?.kind === "tool" && tool.result?.summary).toEqual({
      text: "r".repeat(16 * 1024),
      cut: 0,
    });
  });

  // Review P3-3 of PR #475: the cut mark of the Codex driver after its
  // 16 384 bytes shows, also for the largest count of bytes.
  test("the cut mark of a stored result shows", () => {
    const summary = `${"r".repeat(16 * 1024)}\n[${Number.MAX_SAFE_INTEGER} more bytes]`;
    const rows = rowsOf([
      event(0, "tool_call", { id: "c", name: "Bash", input: { command: "cat" } }),
      event(1, "tool_result", { id: "c", ok: true, summary }),
    ]);
    const tool = rows[0];
    expect(tool?.kind === "tool" && tool.result?.summary).toEqual({ text: summary, cut: 0 });
  });

  // #459, issue 5 (b).
  test("a plan row: the last plan of the turn is the latest, with each status", () => {
    const rows = rowsOf([
      event(0, "plan", { explanation: null, steps: [{ step: "read", status: "pending" }] }),
      event(1, "text", { text: "I read." }),
      event(2, "plan", {
        explanation: "the order",
        steps: [
          { step: "read", status: "completed" },
          { step: "write", status: "in_progress" },
          { step: "ship", status: "pending" },
          { step: "odd", status: "blocked" },
        ],
      }),
    ]);
    expect(rows.map((row) => row.kind)).toEqual(["plan", "text", "plan"]);
    expect(rows[0]).toMatchObject({ kind: "plan", latest: false, explanation: null });
    expect(rows[2]).toEqual({
      kind: "plan",
      idx: 2,
      latest: true,
      explanation: { text: "the order", cut: 0 },
      stepsCut: 0,
      steps: [
        { step: { text: "read", cut: 0 }, status: "completed" },
        { step: { text: "write", cut: 0 }, status: "in_progress" },
        { step: { text: "ship", cut: 0 }, status: "pending" },
        { step: { text: "odd", cut: 0 }, status: "other" },
      ],
    });
  });

  test("a long plan is cut to its limits", () => {
    const steps = Array.from({ length: PLAN_STEP_LIMIT + 3 }, () => ({
      step: "s".repeat(PLAN_TEXT_LIMIT + 5),
      status: "pending",
    }));
    const [row] = rowsOf([
      event(0, "plan", { explanation: "e".repeat(PLAN_TEXT_LIMIT + 1), steps }),
    ]);
    expect(row?.kind).toBe("plan");
    if (row?.kind !== "plan") return;
    expect(row.steps).toHaveLength(PLAN_STEP_LIMIT);
    expect(row.stepsCut).toBe(3);
    expect(row.steps[0]?.step.cut).toBe(5);
    expect(row.explanation?.cut).toBe(1);
  });

  // #459, issue 5 (c).
  test("the text of a subagent goes under its tool call, or is a row of its own", () => {
    const rows = rowsOf([
      event(0, "tool_call", { id: "toolu_task", name: "Task", input: { prompt: "look" } }),
      event(1, "text", { text: "found one", parent: "toolu_task" }),
      event(2, "tool_call", { id: "sub_1", name: "Read", input: { file_path: "a" } }),
      event(3, "text", { text: " and two", parent: "toolu_task" }),
      event(4, "tool_result", { id: "toolu_task", ok: true, summary: "done" }),
      event(5, "text", { text: "lost", parent: "toolu_gone" }),
      event(6, "text", { text: "The agent again." }),
    ]);
    expect(rows.map((row) => row.kind)).toEqual(["tool", "tool", "subagent", "text"]);
    expect(rows[0]).toMatchObject({
      kind: "tool",
      name: "Task",
      subagent: [
        { idx: 1, text: { text: "found one", cut: 0 } },
        { idx: 3, text: { text: " and two", cut: 0 } },
      ],
      result: { ok: true },
    });
    expect(rows[1]).toMatchObject({ kind: "tool", subagent: [] });
    expect(rows[2]).toEqual({
      kind: "subagent",
      idx: 5,
      parent: "toolu_gone",
      text: { text: "lost", cut: 0 },
    });
  });
});

describe("permissionText", () => {
  test.each([
    ["open", "human", "asked for permission"],
    ["allowed", "human", "allowed by you"],
    ["allowed", "rule", "allowed by an Always allow rule"],
    ["denied", "app", "denied by the app"],
    ["closed", "app", "ended with no answer"],
    ["later", "human", "decision: later"],
  ])("%s %s", (decision, by, text) => {
    expect(permissionText(decision, by)).toBe(text);
  });
});

describe("usageText", () => {
  test("each part that the turn has", () => {
    expect(usageText(turn("t"))).toBeNull();
    expect(
      usageText(turn("t", { contextTokens: 41_000, inputTokens: 1200, outputTokens: 300 })),
    ).toBe("context 41k, in 1.2k, out 300 tokens");
  });
});

describe("turnWindow", () => {
  const max = MAX_SHOWN_TURNS;

  test("few turns: all show", () => {
    expect(turnWindow(10, null)).toEqual({ start: 0, olderHidden: 0, newerHidden: 0 });
    expect(turnWindow(10, 5)).toEqual({ start: 0, olderHidden: 0, newerHidden: 0 });
  });

  test("null follows the newest turns", () => {
    expect(turnWindow(max + 30, null)).toEqual({ start: 30, olderHidden: 30, newerHidden: 0 });
  });

  test("a start stops at each end", () => {
    expect(turnWindow(max + 30, -5)).toEqual({ start: 0, olderHidden: 0, newerHidden: 30 });
    expect(turnWindow(max + 30, 999)).toEqual({ start: 30, olderHidden: 30, newerHidden: 0 });
    expect(turnWindow(max + 30, 10)).toEqual({ start: 10, olderHidden: 10, newerHidden: 20 });
  });
});

// #459 (docs/design-agent-view.md, section 4.3).
describe("the summary of a tool call", () => {
  test("takes the first named field that is a string, in the order of the rule", () => {
    expect(toolSummary({ description: "d", path: "/a", command: "ls -la" })).toBe("ls -la");
    expect(toolSummary({ pattern: "TODO", file_path: "/src/a.rs" })).toBe("/src/a.rs");
    expect(toolSummary({ query: "q", url: "https://example.test" })).toBe("https://example.test");
    // A named field that is not a string does not count.
    expect(toolSummary({ command: ["ls"], path: "/b" })).toBe("/b");
  });

  test("else takes the first string field", () => {
    expect(toolSummary({ count: 3, to: ["impl"], body: "Hello there" })).toBe("Hello there");
  });

  test("an input with no string field, or no object, gives an empty summary", () => {
    expect(toolSummary({ count: 3 })).toBe("");
    expect(toolSummary("text")).toBe("");
    expect(toolSummary(null)).toBe("");
    expect(toolSummary(undefined)).toBe("");
  });

  test("is one line of at most 120 characters, with a mark when it is cut", () => {
    expect(toolSummary({ command: "cargo test\n--all" })).toBe("cargo test…");
    const long = "x".repeat(SUMMARY_LIMIT + 10);
    expect(toolSummary({ command: long })).toBe(`${"x".repeat(SUMMARY_LIMIT)}…`);
    expect(toolSummary({ command: "x".repeat(SUMMARY_LIMIT) })).toBe("x".repeat(SUMMARY_LIMIT));
  });

  test("shows a hidden character as [U+XXXX]", () => {
    expect(toolSummary({ command: "ls\u202e" })).toContain("[U+202E]");
  });

  test("the row of a tool call has its summary", () => {
    const rows = rowsOf([
      event(0, "tool_call", { id: "c", name: "Read", input: { file_path: "/a" } }),
    ]);
    expect(rows[0]).toMatchObject({ kind: "tool", summary: "/a" });
  });
});

describe("the first lines of a result", () => {
  test("gives at most the count, and the count of the other lines", () => {
    expect(headLines("a\nb", 5)).toEqual({ head: "a\nb", more: 0, rest: 0 });
    expect(headLines("1\n2\n3\n4\n5\n6\n7", 5)).toEqual({
      head: "1\n2\n3\n4\n5",
      more: 2,
      rest: 4,
    });
    // A last line break is no line.
    expect(headLines("1\n2\n3\n4\n5\n", 5)).toEqual({
      head: "1\n2\n3\n4\n5\n",
      more: 0,
      rest: 0,
    });
  });

  // Review P3-5 of PR #470.
  test("one long line also folds, at RESULT_HEAD_CHARS, and a surrogate pair is not cut", () => {
    const long = "x".repeat(RESULT_HEAD_CHARS + 50);
    expect(headLines(long, 5)).toEqual({
      head: "x".repeat(RESULT_HEAD_CHARS),
      more: 0,
      rest: 50,
    });
    const emoji = `${"x".repeat(RESULT_HEAD_CHARS - 1)}\u{1F600}tail`;
    const { head } = headLines(emoji, 5);
    expect(head).toBe("x".repeat(RESULT_HEAD_CHARS - 1));
    expect(headLines("x".repeat(RESULT_HEAD_CHARS), 5).rest).toBe(0);
  });
});
