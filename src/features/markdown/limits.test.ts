import { describe, expect, test } from "vitest";
import { isHidden, isRefused } from "./hubCharacters";
import { lineNesting, MARKDOWN_LIMITS, plainReason } from "./limits";

function nesting(line: string): number {
  return lineNesting(line, 0);
}

describe("lineNesting", () => {
  test.each([
    ["text", 0],
    ["- a", 1],
    ["> a", 1],
    ["1. a", 1],
    ["123) a", 1],
    ["> > > a", 3],
    [">>>a", 3],
    ["- - - a", 3],
    ["> - 1. a", 3],
    ["  - a", 2],
    ["    - a", 3],
    [">     - a", 4],
    ["\t- a", 3],
    ["-a", 0],
    ["1.a", 0],
    ["1234567890. a", 0],
    ["*emphasis*", 0],
    ["- ", 1],
    ["-", 1],
  ])("%j has nesting %d", (line, expected) => {
    expect(nesting(line)).toBe(expected);
  });

  test("is never less than the real nesting of indented lists", () => {
    // Each level of a nested list needs 2 more columns of indent.
    const lines = Array.from({ length: 12 }, (_, level) => `${"  ".repeat(level)}- a`);
    lines.forEach((line, level) => {
      expect(nesting(line)).toBeGreaterThanOrEqual(level + 1);
    });
  });
});

describe("plainReason", () => {
  test("a usual message is Markdown", () => {
    expect(plainReason("@impl please fix `parse()`:\n\n- one\n- two\n\n> quote")).toBeNull();
    expect(plainReason("")).toBeNull();
  });

  test("a line deeper than the limit is plain text", () => {
    const limit = MARKDOWN_LIMITS.maxNesting;
    expect(plainReason(`${"> ".repeat(limit)}a`)).toBeNull();
    expect(plainReason(`${"> ".repeat(limit + 1)}a`)).toBe("nesting");
    expect(plainReason(`ok\n\n${"- ".repeat(limit + 1)}a`)).toBe("nesting");
  });

  test("a long run of one emphasis character or bracket is plain text", () => {
    const limit = MARKDOWN_LIMITS.maxRun;
    for (const c of ["*", "_", "~", "[", "]"]) {
      expect(plainReason(`a${c.repeat(limit)}b`)).toBeNull();
      expect(plainReason(`a${c.repeat(limit + 1)}b`)).toBe("markup");
    }
    // A run of `-` or `=` (a rule or a setext line) is not a risk.
    expect(plainReason("-".repeat(200))).toBeNull();
  });

  test("much markup is plain text", () => {
    expect(plainReason("*a* ".repeat(MARKDOWN_LIMITS.maxMarkup))).toBe("markup");
    expect(plainReason("a\n".repeat(MARKDOWN_LIMITS.maxMarkup + 1))).toBe("markup");
    expect(plainReason("www.a.b ".repeat(MARKDOWN_LIMITS.maxMarkup / 3 + 1))).toBe("markup");
  });

  test("a carriage return ends a line, as for the parser (review round 2, P1 1)", () => {
    expect(plainReason(`x\r${">".repeat(1200)} x`)).toBe("nesting");
    expect(plainReason(`x\r\n${"- ".repeat(800)}x`)).toBe("nesting");
  });

  test("backtick runs of many different lengths are plain text (review round 2, P1 3)", () => {
    const limit = MARKDOWN_LIMITS.maxBacktickLengths;
    const runs = (count: number) =>
      Array.from({ length: count }, (_, index) => `${"`".repeat(index + 1)}a `).join("");
    expect(plainReason(runs(limit))).toBeNull();
    expect(plainReason(runs(limit + 1))).toBe("markup");
    expect(plainReason(`${runs(62)}${"b ".repeat(15000)}`)).toBe("markup");
    // The same length many times is fine.
    expect(plainReason("`a` ".repeat(300))).toBeNull();
  });

  test("a text over the size limit is plain text", () => {
    expect(plainReason("a".repeat(MARKDOWN_LIMITS.maxChars))).toBeNull();
    expect(plainReason("a".repeat(MARKDOWN_LIMITS.maxChars + 1))).toBe("size");
  });

  test("the check is fast for each kind of 32 KiB text", () => {
    const size = 32 * 1024;
    for (const unit of ["a", "-", " ", "> ", "- ", "1. ", "*", "[", "`", "\n", "w", "www.", "@"]) {
      const text = unit.repeat(Math.floor(size / unit.length));
      const start = performance.now();
      plainReason(text);
      // About 1 ms on a quiet machine. The margin is for a loaded machine.
      expect(performance.now() - start, unit).toBeLessThan(1000);
    }
  });
});

describe("the sources of the timeline, the composer and the Markdown", () => {
  test("hold no hidden character (write it as an escape such as \\u202e)", () => {
    const sources = import.meta.glob<string>(
      ["../markdown/*.{ts,tsx}", "../composer/*.{ts,tsx}", "../timeline/*.{ts,tsx}"],
      { query: "?raw", import: "default", eager: true },
    );
    expect(Object.keys(sources).length).toBeGreaterThan(10);
    for (const [path, text] of Object.entries(sources)) {
      const hidden = [...text].filter(
        (char) => (isRefused(char) || isHidden(char)) && char !== "\n" && char !== "\t",
      );
      expect(hidden, path).toEqual([]);
    }
  });
});
