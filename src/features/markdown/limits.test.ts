import { describe, expect, test } from "vitest";
import { lineNesting, MARKDOWN_LIMITS, plainReason } from "./limits";
import { isHiddenCharacter, showHidden } from "./visible";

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

describe("showHidden", () => {
  test("shows each hidden character as its code point", () => {
    expect(showHidden("a\u202eb\u2066c\u2028d\u{e0041}e\u001bf\u0085g")).toBe(
      "a[U+202E]b[U+2066]c[U+2028]d[U+E0041]e[U+001B]f[U+0085]g",
    );
  });

  test("keeps tab, line feed, carriage return, form feed, joiners, marks and emoji", () => {
    const marks = String.fromCodePoint(0x200d, 0x20, 0x200c, 0x20, 0x200e, 0x20, 0x200f);
    const text = `a\tb\nc\rd\fe ${marks} 👩${String.fromCodePoint(0x200d)}💻 שלום`;
    expect(showHidden(text)).toBe(text);
  });

  test("knows the ranges", () => {
    expect([0x09, 0x0a, 0x0c, 0x0d, 0x20, 0x200d].some(isHiddenCharacter)).toBe(false);
    expect(
      [0x00, 0x1f, 0x7f, 0x9f, 0x202a, 0x2069, 0xe0000, 0xe007f].every(isHiddenCharacter),
    ).toBe(true);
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
      const hidden = [...text].filter((char) => {
        const code = char.codePointAt(0) ?? 0;
        return isHiddenCharacter(code) || (code >= 0x200b && code <= 0x200f) || code === 0xfeff;
      });
      expect(hidden, path).toEqual([]);
    }
  });
});
