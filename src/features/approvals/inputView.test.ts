// @vitest-environment node
// The input of a request as the tray shows it: no field stays hidden
// (decision 5), and each hidden character shows.

import { describe, expect, test } from "vitest";
import { boxText, inputView, lastLine, lineCount, MAX_BLANKS, visibleText } from "./inputView";

describe("inputView", () => {
  test("a replacement in one file, with each other field", () => {
    const view = inputView(
      JSON.stringify({ file_path: "/r/a.ts", old_string: "a", new_string: "b", replace_all: true }),
    );
    expect(view).toEqual({
      kind: "files",
      files: [
        {
          path: "/r/a.ts",
          change: "replace",
          parts: [
            { label: "Old text", text: "a" },
            { label: "New text", text: "b" },
          ],
        },
      ],
      other: JSON.stringify({ replace_all: true }, null, 2),
    });
  });

  test("the new content of a file, and a list of edits", () => {
    expect(inputView(JSON.stringify({ file_path: "/r/b", content: "hi" }))).toMatchObject({
      kind: "files",
      files: [{ path: "/r/b", change: "write", parts: [{ label: "New content", text: "hi" }] }],
      other: null,
    });
    const edits = inputView(
      JSON.stringify({
        file_path: "/r/c",
        edits: [{ old_string: "x", new_string: "y", replace_all: false }],
      }),
    );
    expect(edits).toMatchObject({
      kind: "files",
      files: [
        {
          parts: [
            { label: "Edit 1: old text", text: "x" },
            { label: "Edit 1: new text", text: "y" },
            {
              label: "Edit 1: other fields",
              text: JSON.stringify({ replace_all: false }, null, 2),
            },
          ],
        },
      ],
    });
  });

  test("a list of changes; a kind with an unknown field shows the kind", () => {
    const view = inputView(
      JSON.stringify({
        changes: [{ path: "/r/d", kind: { type: "update", extra: 1 }, diff: "-a\n+b" }],
      }),
    );
    expect(view).toMatchObject({
      kind: "files",
      files: [
        {
          path: "/r/d",
          change: "update",
          parts: [
            { label: "Diff", text: "-a\n+b" },
            {
              label: "Other fields",
              text: JSON.stringify({ kind: { type: "update", extra: 1 } }, null, 2),
            },
          ],
        },
      ],
    });
  });

  test("a shape that the view does not know shows as JSON", () => {
    expect(inputView(JSON.stringify({ changes: [{ path: 1 }] }))).toEqual({
      kind: "json",
      text: JSON.stringify({ changes: [{ path: 1 }] }, null, 2),
    });
    expect(inputView("[1,2]")).toEqual({ kind: "json", text: "[\n  1,\n  2\n]" });
    expect(inputView("{not json")).toEqual({ kind: "text", text: "{not json" });
  });
});

describe("visibleText", () => {
  test("keeps space, tab and line feed, and shows each other hidden character", () => {
    expect(visibleText("a b\tc\nd")).toBe("a b\tc\nd");
    expect(visibleText("a\rb c⁦d\u0000e")).toBe("a[U+000D]b[U+00A0]c[U+2066]d[U+0000]e");
  });

  test("a long run of combining marks shows as a count", () => {
    expect(visibleText(`e${"́".repeat(20)}`)).toBe("e[+20 marks]");
  });
});

describe("boxText", () => {
  test("keeps two empty lines and short runs of spaces, and marks longer runs", () => {
    expect(boxText("a\n\n\nb")).toBe("a\n\n\nb");
    expect(boxText("a\n\n \n\t\nb")).toBe("a\n[3 empty lines]\nb");
    expect(boxText(`a${" ".repeat(MAX_BLANKS)}b`)).toBe(`a${" ".repeat(MAX_BLANKS)}b`);
    expect(boxText(`a${" \t".repeat(MAX_BLANKS)}b`)).toBe(`a[${2 * MAX_BLANKS} blank characters]b`);
  });

  test("hidden characters still show as code points", () => {
    expect(boxText("a‮b")).toBe("a[U+202E]b");
  });
});

describe("lineCount and lastLine", () => {
  test("count the lines and give the last line that is not empty", () => {
    expect(lineCount("a")).toBe(1);
    expect(lineCount("a\nb\n")).toBe(3);
    expect(lastLine("a\nrm -rf x\n  \n")).toBe("rm -rf x");
    expect(lastLine(" \n")).toBeNull();
  });
});
