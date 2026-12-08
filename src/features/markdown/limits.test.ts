import { describe, expect, test } from "vitest";
import { isHidden, isRefused } from "./hubCharacters";
import { lineNesting, MARKDOWN_LIMITS, plainReason } from "./limits";
import { RENDER_BUDGET } from "./pipeline";
import { CACHE_SIZE, LOAD_DEADLINE_MS, MAX_LOAD_FAILURES, PARSE_DEADLINE_MS } from "./runner";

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

describe("the values of the limits (round 3 P3 1)", () => {
  test("are the values that the PR states", () => {
    expect(MARKDOWN_LIMITS).toEqual({
      maxChars: 32 * 1024,
      maxNesting: 8,
      maxRun: 16,
      maxBacktickLengths: 6,
      maxCellEstimate: 8000,
      maxLinkTrail: 32,
      htmlOpenerWeight: 20,
      maxMarkup: 2000,
    });
  });

  test("the budgets of the tree and the runner are the values that the PR states", () => {
    expect(RENDER_BUDGET).toEqual({ maxDepth: 32, maxNodes: 2000, maxCells: 600, maxText: 40_000 });
    expect(PARSE_DEADLINE_MS).toBe(200);
    expect(CACHE_SIZE).toBe(300);
    expect(LOAD_DEADLINE_MS).toBe(5_000);
    expect(MAX_LOAD_FAILURES).toBe(3);
  });

  test("an HTML opener (`<!`, `<?`) weighs 20 more than other markup (round 4 P3 1)", () => {
    // Each `<!x ` counts 1 for `<` and 20 for the opener: 95 openers count
    // 1996 with the line, 96 count 2017. With a weight of 1, 96 count 193.
    for (const opener of ["<!", "<?"]) {
      expect(plainReason(`${opener}x `.repeat(95))).toBeNull();
      expect(plainReason(`${opener}x `.repeat(96))).toBe("markup");
    }
    // The same count of `<` with no opener is not a risk.
    expect(plainReason("<x ".repeat(96))).toBeNull();
  });

  test("an emphasis character weighs 2", () => {
    expect(plainReason("*a".repeat(999))).toBeNull();
    expect(plainReason("*a".repeat(1000))).toBe("markup");
  });

  test("a link trail counts only after a link start on the same line", () => {
    expect(plainReason(`progress ${".".repeat(200)} done`)).toBeNull();
    expect(plainReason(`www.x.example/${".".repeat(32)}a`)).toBeNull();
    expect(plainReason(`www.x.example/${".".repeat(33)}a`)).toBe("markup");
    expect(
      plainReason(`see https://x.example
${".".repeat(200)}`),
    ).toBeNull();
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

  test("the check reads each kind of 32 KiB text in one pass", () => {
    // The check has one loop over the characters and no regular expression,
    // so it is linear by construction. This test runs it on the inputs that
    // were slow for the parser; it checks the result, not the clock.
    const size = 32 * 1024;
    const results = ["a", "-", " ", "> ", "- ", "1. ", "*", "[", "`", "\n", "w", "www.", "@"].map(
      (unit) => plainReason(unit.repeat(Math.floor(size / unit.length))),
    );
    expect(results).toEqual([
      null,
      null,
      null,
      "nesting",
      "nesting",
      "nesting",
      "markup",
      "markup",
      "markup",
      "markup",
      null,
      "markup",
      "markup",
    ]);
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
