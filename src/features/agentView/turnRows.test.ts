// @vitest-environment node
// The rows of a turn (docs/design-agent-view.md, section 4.3): each text in
// full, and the words about a part that is not in the store.

import { describe, expect, test } from "vitest";
import driversRs from "../../../src-tauri/src/drivers/mod.rs?raw";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import { turn } from "../../state/testing";
import { cutResult } from "./testing";
import {
  CUT_MARK,
  inputFields,
  LIMITS,
  MAX_FIELDS,
  missingText,
  partOf,
  permissionText,
  type Row,
  resultOf,
  rowsOf,
  rowWeight,
  sameRow,
  storedText,
  thinkingPieces,
  usageText,
} from "./turnRows";

function event(idx: number, kind: TranscriptEvent["kind"], payload: unknown): TranscriptEvent {
  return { idx, kind, payload: typeof payload === "string" ? payload : JSON.stringify(payload) };
}

/** The fields as `name=text`. */
function fields(input: unknown, size = 0): string[] {
  return inputFields(input, size).map(
    ({ name, value }) => `${name ?? "-"}=${value.text}${value.missing === null ? "" : " (cut)"}`,
  );
}

function tool(row: Row | undefined): Extract<Row, { kind: "tool" }> {
  if (row?.kind !== "tool") throw new Error("not a tool row");
  return row;
}

describe("rowsOf", () => {
  test("text, tool call with its result, permission and error, in idx order", () => {
    const rows = rowsOf([
      event(3, "permission", { approval: "a1", tool: "Bash", decision: "allowed", by: "human" }),
      event(0, "text", { text: "I start." }),
      event(1, "tool_call", { id: "c1", name: "Bash", input: { command: "ls" } }),
      event(2, "tool_result", { id: "c1", ok: true, summary: "file.txt" }),
      event(4, "error", { message: "late", kind: "other", recoverable: true }),
    ]);
    expect(rows.map((row) => [row.idx, row.kind])).toEqual([
      [0, "text"],
      [1, "tool"],
      [3, "permission"],
      [4, "error"],
    ]);
    expect(rows[1]).toMatchObject({
      name: "Bash",
      bus: false,
      input: [{ name: "command", value: { text: "ls", missing: null } }],
      result: { ok: true, output: { text: "file.txt", missing: null } },
    });
    expect(rows[2]).toMatchObject({ tool: "Bash", text: "allowed by you" });
  });

  test("each text is in full, also a very long one", () => {
    const long = "line of a text\n".repeat(100_000);
    const rows = rowsOf([
      event(0, "text", { text: long }),
      event(1, "tool_call", { id: "c", name: "n".repeat(500), input: { body: long } }),
      event(2, "tool_result", { id: "c", ok: true, summary: long }),
      event(3, "steered", { text: long }),
      event(4, "error", { message: long }),
      event(5, "plan", { explanation: long, steps: [{ step: long, status: "pending" }] }),
      event(6, "text", { parent: "c", text: long }),
      event(7, "new_kind" as TranscriptEvent["kind"], { text: long }),
    ]);
    const full = { text: long, missing: null };
    expect(rows[0]).toMatchObject({ text: full });
    expect(tool(rows[1]).name).toBe("n".repeat(500));
    expect(tool(rows[1]).input).toEqual([{ name: "body", value: full }]);
    expect(tool(rows[1]).result?.output).toEqual(full);
    expect(tool(rows[1]).subagent).toEqual([{ idx: 6, text: full }]);
    expect(rows[2]).toMatchObject({ kind: "steered", text: full });
    expect(rows[3]).toMatchObject({ kind: "error", text: full });
    expect(rows[4]).toMatchObject({ kind: "plan", explanation: full, steps: [{ step: full }] });
    expect(rows[5]).toMatchObject({ kind: "other", label: "new_kind" });
    expect(rows).toHaveLength(6);
  });

  test("a bus tool is marked", () => {
    const rows = rowsOf([event(0, "tool_call", { id: "c", name: "mcp__room__send", input: {} })]);
    expect(tool(rows[0]).bus).toBe(true);
  });

  test("a result with no call, a second result and a payload that is not JSON are rows of their own", () => {
    const rows = rowsOf([
      event(0, "tool_result", { id: "x", summary: "late" }),
      event(1, "tool_call", { id: "c", name: "Bash", input: null }),
      event(2, "tool_result", { id: "c", ok: false, summary: "first" }),
      event(3, "tool_result", { id: "c", ok: true, summary: "second" }),
      event(4, "text", "{not json"),
    ]);
    expect(rows.map((row) => row.kind)).toEqual(["result", "tool", "result", "other"]);
    expect(rows[0]).toMatchObject({ result: { ok: null } });
    expect(tool(rows[1]).result?.ok).toBe(false);
    expect(rows[3]).toMatchObject({ text: { text: "{not json" } });
  });

  test("the text of a subagent with no call in the turn is a row of its own", () => {
    const own = event(0, "text", { parent: "gone", text: "I looked." });
    expect(rowsOf([own])[0]).toMatchObject({ kind: "subagent", parent: "gone" });
    expect(partOf(own)).toBeNull();
    expect(partOf(event(1, "text", { text: "I" }))).toEqual({ kind: "text", text: "I" });
  });

  test("a new result changes only the row of its call", () => {
    const events = [
      event(0, "tool_call", { id: "a", name: "A", input: {} }),
      event(1, "tool_call", { id: "b", name: "B", input: {} }),
    ];
    const before = rowsOf(events);
    const after = rowsOf([...events, event(2, "tool_result", { id: "b", ok: true, summary: "" })]);
    const same = (index: number) => sameRow(before[index] as Row, after[index] as Row);
    expect(same(0)).toBe(true);
    expect(same(1)).toBe(false);
    // The rows of the first list stay as they are.
    expect(tool(before[1]).result).toBeNull();
    expect(tool(after[1]).result).not.toBeNull();
  });
});

// #490.
describe("a tool result with only its first part in the page", () => {
  const output = "0123456789abcde\n".repeat(12_000);
  const page = cutResult(1, "c", output);

  test("the first part has no mark, and the rest has its row and its size", () => {
    const rows = rowsOf([event(0, "tool_call", { id: "c", name: "Read", input: {} }), page]);
    expect(tool(rows[0]).result).toEqual({
      ok: true,
      output: { text: output.slice(0, 16_384), missing: null },
      rest: { idx: 1, bytes: output.length - 16_384 },
    });
    // The size of the whole text, so that a load does not change the window.
    expect(rowWeight(rows[0] as Row)).toBeGreaterThan(output.length);
  });

  test("the limits of the results have the limit of the drivers", () => {
    const limit = /MAX_TOOL_RESULT_BYTES: usize = (\d+) \* 1024;/.exec(driversRs)?.[1];
    expect(LIMITS.result.map((size) => size / 1024)).toContain(Number(limit));
  });

  test("the whole row has the whole text, and a longer one the true size of its missing part", () => {
    const whole = (summary: string) =>
      resultOf(event(1, "tool_result", { id: "c", ok: true, summary }));
    expect(whole(output)).toEqual({
      ok: true,
      output: { text: output, missing: null },
      rest: null,
    });
    const limit = "x".repeat(262_144);
    const missing = { bytes: 1_234_567 };
    expect(whole(`${limit}\n[1234567 more bytes]`)?.output).toEqual({ text: limit, missing });
    // A token that the supervisor replaced after the cut makes the text shorter.
    const short = limit.slice(300);
    expect(whole(`${short}\n[1234567 more bytes]`)?.output).toEqual({ text: short, missing });
    expect(resultOf(event(0, "text", { text: "a" }))).toBeNull();
  });
});

describe("the thinking summary", () => {
  const shown = (text: string, live = false) =>
    thinkingPieces(text, live).map((piece) => (piece.title ? `T:${piece.text}` : piece.text));

  test("is a row of its own, in the order of the stream, with the whole text", () => {
    const long = "I look at it.\n".repeat(20_000);
    const rows = rowsOf([
      event(0, "thinking", { text: long }),
      event(1, "text", { text: "Done." }),
      event(2, "thinking", { text: "Again." }),
    ]);
    expect(rows).toMatchObject([
      { kind: "thinking", text: { text: long, missing: null } },
      { kind: "text" },
      { kind: "thinking", text: { text: "Again.", missing: null } },
    ]);
  });

  test("a line that is only a bold text is a title, and each other character stays", () => {
    expect(shown("**Check the range**\n\nI  read\n    it.\n\n**Write the *fix***\n\n")).toEqual([
      "T:Check the range\n",
      "\nI  read\n    it.\n\n**Write the *fix***",
    ]);
    expect(shown("**One**\n\n**Two**")).toEqual(["T:One\n", "\n", "T:Two"]);
    for (const text of ["a **b** c", "**a** and **b**", "****", "2 ** 3", "* a\n* b", "** a **"]) {
      expect(shown(text)).toEqual([text]);
    }
  });

  test("a title that the model writes now has no asterisks", () => {
    for (const text of ["**Che", "**Check*", "**Check**"]) {
      expect(shown(`I read.\n${text}`, true).at(-1)).toMatch(/^T:Chec?k?$/);
    }
    expect(shown("**Che")).toEqual(["**Che"]);
    expect(shown("**Che\nck", true)).toEqual(["**Che\nck"]);
  });
});

describe("inputFields", () => {
  test("each field on its own, a string with its real line breaks", () => {
    expect(
      fields({ to: ["human", "rev"], kind: "result", reply_to: 6, body: "One.\n\nTwo.", x: null }),
    ).toEqual(['to=["human","rev"]', "kind=result", "reply_to=6", "body=One.\n\nTwo.", "x=null"]);
  });

  test("a value in a list or an object has its path", () => {
    expect(
      fields({
        edits: [{ old_string: "a\nb", new_string: "c" }],
        lines: ["one\ntwo", "three"],
        meta: { deep: { ok: true } },
        empty: {},
        none: [],
      }),
    ).toEqual([
      "edits[0].old_string=a\nb",
      "edits[0].new_string=c",
      "lines[0]=one\ntwo",
      "lines[1]=three",
      "meta.deep.ok=true",
      "empty={}",
      "none=[]",
    ]);
  });

  test("an input that is not an object, and no input", () => {
    expect(fields("a\nb")).toEqual(["-=a\nb"]);
    expect(fields(undefined)).toEqual([]);
    expect(fields({})).toEqual(["-={}"]);
  });

  test("an input with very many values, or very deep, shows whole as JSON", () => {
    const wide = Object.fromEntries(
      Array.from({ length: MAX_FIELDS + 5 }, (_, index) => [`k${index}`, index]),
    );
    expect(fields(wide)).toEqual([`-=${JSON.stringify(wide, null, 2)}`]);
    let deep: unknown = "end";
    for (let level = 0; level < 100; level += 1) deep = { a: deep };
    const [only] = inputFields(deep);
    expect(only?.value.text).toContain('"end"');
    expect(inputFields(deep)).toHaveLength(1);
  });

  test("a cut of the driver in a large input is a missing part, not a text", () => {
    const input = {
      a: `start${CUT_MARK}`,
      list: ["x", CUT_MARK],
      more: { b: 1, [CUT_MARK]: true },
    };
    expect(fields(input, 200_000)).toEqual([
      "a=start (cut)",
      'list=["x"] (cut)',
      "more.b=1",
      "more= (cut)",
    ]);
    // A small input was never cut: it can be a file that holds the mark.
    expect(fields({ a: `start${CUT_MARK}` }, 100)).toEqual([`a=start${CUT_MARK}`]);
  });
});

describe("storedText", () => {
  test("the mark with a size at the limit of the driver", () => {
    const body = "x".repeat(16_384);
    expect(storedText(`${body}\n[48211 more bytes]`, LIMITS.result)).toEqual({
      text: body,
      missing: { bytes: 48_211 },
    });
    // The driver counts bytes, not characters.
    const wide = "é".repeat(8192);
    expect(storedText(`${wide}\n[1 more bytes]`, LIMITS.result).missing).toEqual({ bytes: 1 });
    expect(storedText(`${"x".repeat(4096)}\n[7 more bytes]`, LIMITS.result).missing).toEqual({
      bytes: 7,
    });
  });

  test("the mark with no size at a limit of a driver", () => {
    for (const [size, limits] of [
      [1021, LIMITS.error],
      [1024, LIMITS.plan],
      [1024, LIMITS.small],
      [4093, LIMITS.result],
      [16_381, LIMITS.result],
      [16_384, LIMITS.subagent],
    ] as const) {
      const body = "x".repeat(size);
      const want = { text: body, missing: { bytes: null } };
      expect(storedText(`${body}…`, limits), `${size}`).toEqual(want);
    }
    const long = "x".repeat(8192);
    expect(storedText(`${long}${CUT_MARK}`)).toEqual({ text: long, missing: { bytes: null } });
  });

  test("a text that only looks like a cut text keeps each character", () => {
    for (const text of [
      "And so on…",
      "a\n[12 more bytes]",
      `${"x".repeat(9000)}\n[12 more bytes]`,
      `const CUT_MARK = "${CUT_MARK}`,
      `${"x".repeat(20_000)}…`,
      "",
    ]) {
      for (const limits of Object.values(LIMITS)) {
        expect(storedText(text, limits)).toEqual({ text, missing: null });
      }
    }
  });

  test("only a kind of text with the limit has the words: a text of the agent keeps its last character", () => {
    const text = `${"x".repeat(1024)}…`;
    const cut = { text: "x".repeat(1024), missing: { bytes: null } };
    const whole = { text, missing: null };
    const rows = rowsOf([
      event(0, "text", { text }),
      event(1, "text", { text: `${"x".repeat(16_381)}…` }),
      event(2, "steered", { text }),
      event(3, "error", { message: text }),
      event(4, "plan", { explanation: text, steps: [{ step: text, status: "pending" }] }),
      event(5, "tool_result", { id: "none", ok: true, summary: text }),
    ]);
    expect(rows).toMatchObject([
      { kind: "text", text: whole },
      { kind: "text", text: { missing: null } },
      { kind: "steered", text: whole },
      { kind: "error", text: cut },
      { kind: "plan", explanation: cut, steps: [{ step: cut }] },
      { kind: "result", result: { output: whole } },
    ]);
  });

  test("the query and the result of a web search are cut at 1 KiB, and a call of another tool is not", () => {
    const query = `${"q".repeat(1024)}…`;
    const cut = { text: "q".repeat(1024), missing: { bytes: null } };
    const whole = { text: query, missing: null };
    const of = (name: string) =>
      rowsOf([
        event(0, "tool_call", { id: "c", name, input: { query } }),
        event(1, "tool_result", { id: "c", ok: true, summary: query }),
      ]);
    expect(of("webSearch")).toMatchObject([
      { input: [{ name: "query", value: cut }], result: { output: cut } },
    ]);
    expect(of("Bash")).toMatchObject([
      { input: [{ name: "query", value: whole }], result: { output: whole } },
    ]);
  });

  test("the words name the size of the missing part, or say that it is not known", () => {
    expect(missingText({ bytes: 48_211 })).toContain("48,211 bytes are not stored");
    expect(missingText({ bytes: 1 })).toContain("1 byte is not stored");
    expect(missingText({ bytes: null })).toContain("did not store the size");
  });
});

describe("the texts of a permission and of the usage", () => {
  test("permissionText", () => {
    expect(permissionText("open", "")).toBe("asked for permission");
    expect(permissionText("denied", "rule")).toBe("denied by an Always allow rule");
    expect(permissionText("closed", "app")).toBe("ended with no answer");
    expect(permissionText("other", "toString")).toBe("decision: other");
  });

  test("usageText", () => {
    expect(usageText(turn("t"))).toBeNull();
    expect(
      usageText(turn("t", { contextTokens: 41_000, inputTokens: 1200, outputTokens: 300 })),
    ).toBe("context 41k, in 1.2k, out 300 tokens");
  });
});
