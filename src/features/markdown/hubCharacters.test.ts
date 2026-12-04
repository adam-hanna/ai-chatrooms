// The character rules of the timeline are a copy of the rules of the hub.
// These tests read `validate.rs` as text and fail when the two differ.

import { describe, expect, test } from "vitest";
import validateSource from "../../../src-tauri/src/hub/validate.rs?raw";
import {
  BLANK_LETTERS,
  type CodeRange,
  forDisplay,
  INVISIBLE_RANGES,
  isHidden,
  isRefused,
  MAX_EXTRA_HIDDEN,
  MAX_HIDDEN_RUN,
  PERMITTED_CONTROLS,
  REFUSED_RANGES,
  textForDisplay,
} from "./hubCharacters";

/** The body of the Rust function `name`, to its first line that is only `}`. */
function rustFunction(name: string): string {
  const start = validateSource.indexOf(`fn ${name}(`);
  if (start < 0) {
    throw new Error(`validate.rs has no fn ${name}`);
  }
  const end = validateSource.indexOf("\n}\n", start);
  return validateSource.slice(start, end);
}

/** Each `'\u{X}'` and `'\u{X}'..='\u{Y}'` of a Rust text, in order. */
function rustRanges(text: string): CodeRange[] {
  const ranges: CodeRange[] = [];
  for (const match of text.matchAll(/'\\u\{([0-9a-f]+)\}'(?:\.\.='\\u\{([0-9a-f]+)\}')?/g)) {
    const low = Number.parseInt(match[1] ?? "", 16);
    const high = match[2] === undefined ? low : Number.parseInt(match[2], 16);
    ranges.push([low, high]);
  }
  return ranges;
}

function rustConstant(name: string): number {
  const match = new RegExp(`const ${name}: usize = (\\d+);`).exec(validateSource);
  if (match?.[1] === undefined) {
    throw new Error(`validate.rs has no const ${name}`);
  }
  return Number(match[1]);
}

describe("the copy of the hub rules", () => {
  test("the refused ranges are those of `refused`", () => {
    const rust = rustRanges(rustFunction("refused"));
    // The first entries are the permitted controls (form feed is `\u{c}`) and ESC.
    expect(rust.slice(0, 2)).toEqual([
      [0x0c, 0x0c],
      [0x1b, 0x1b],
    ]);
    expect(rust.slice(2)).toEqual(REFUSED_RANGES);
    expect(rustFunction("refused")).toContain(`'\\t' | '\\n' | '\\r' | '\\u{c}' => None`);
    expect([...PERMITTED_CONTROLS].sort((a, b) => a - b)).toEqual([0x09, 0x0a, 0x0c, 0x0d]);
  });

  test("the invisible ranges are those of `is_invisible`", () => {
    expect(rustRanges(rustFunction("is_invisible"))).toEqual(INVISIBLE_RANGES);
  });

  test("the blank letters are those of `is_blank`", () => {
    expect(rustRanges(rustFunction("is_blank")).map(([code]) => code)).toEqual(BLANK_LETTERS);
  });

  test("the limits are those of the hub", () => {
    expect(rustConstant("MAX_HIDDEN_RUN")).toBe(MAX_HIDDEN_RUN);
    expect(rustConstant("MAX_EXTRA_HIDDEN")).toBe(MAX_EXTRA_HIDDEN);
  });
});

describe("the rules", () => {
  test("refused, hidden and permitted characters", () => {
    for (const code of [0x1b, 0x00, 0x7f, 0x85, 0x202e, 0x2066, 0x2028, 0xe0041, 0xfff9, 0x206a]) {
      expect(isRefused(String.fromCodePoint(code)), code.toString(16)).toBe(true);
    }
    for (const char of ["\t", "\n", "\r", "\f", "a", " ", "\u200b"]) {
      expect(isRefused(char), JSON.stringify(char)).toBe(false);
    }
    for (const code of [0x200b, 0x200d, 0xfeff, 0xfe0f, 0x00ad, 0x3164]) {
      expect(isHidden(String.fromCodePoint(code)), code.toString(16)).toBe(true);
    }
    for (const code of [0x20, 0xa0, 0x2800, 0x61, 0x202e]) {
      expect(isHidden(String.fromCodePoint(code)), code.toString(16)).toBe(false);
    }
  });

  test("each refused character shows as its code point", () => {
    expect(textForDisplay("a\u202eb\ufff9c\u206ad\u001be")).toBe(
      "a[U+202E]b[U+FFF9]c[U+206A]d[U+001B]e",
    );
  });

  test("a row of hidden characters longer than the hub permits shows", () => {
    const ok = `ok${"\u200b".repeat(MAX_HIDDEN_RUN)}x`;
    expect(textForDisplay(ok)).toBe(ok);
    expect(textForDisplay(`ok${"\u200b".repeat(MAX_HIDDEN_RUN + 1)}x`)).toBe(
      `ok${"[U+200B]".repeat(MAX_HIDDEN_RUN + 1)}x`,
    );
    // A line feed in the row adds one to the limit, as in the hub.
    const withLine = `ok${"\u200b".repeat(MAX_HIDDEN_RUN)}\n\u200bx`;
    expect(textForDisplay(withLine)).toBe(withLine);
  });

  test("a row split over many texts is one row", () => {
    const parts = ["All tests pass.", ...Array.from({ length: 20 }, () => "\ufe00")];
    const shown = forDisplay(parts);
    expect(shown.slice(1).every((part) => part === "[U+FE00]")).toBe(true);
  });

  test("1800 variation selectors after a short text show (review round 2, P2 1)", () => {
    const shown = textForDisplay(`All tests pass.${"\ufe00\ufe01".repeat(900)}`);
    expect(shown.startsWith("All tests pass.[U+FE00][U+FE01]")).toBe(true);
    expect(shown).not.toMatch(/[\ufe00\ufe01]/u);
  });

  test("an emoji with its joiners and selectors stays as it is", () => {
    const text = `ok 👩${"\u200d"}💻 ❤${"\ufe0f"} 🏳${"\ufe0f\u200d"}🌈`;
    expect(textForDisplay(text)).toBe(text);
  });

  test("more than 4 combining marks on one character show as a count (review round 2, P3 1)", () => {
    expect(textForDisplay(`x${"\u0346".repeat(150)}y`)).toBe("x[+150 marks]y");
    const vietnamese = "Vi\u1ec7t nam e\u0301\u0302";
    expect(textForDisplay(vietnamese)).toBe(vietnamese);
    const four = `x${"\u0346".repeat(4)}`;
    expect(textForDisplay(four)).toBe(four);
  });
});

describe("the total rule", () => {
  test("many short rows of hidden characters show when the body has more hidden than visible ones", () => {
    const text = `x${"\u200b".repeat(MAX_HIDDEN_RUN)}`.repeat(20);
    const shown = textForDisplay(text);
    expect(shown).not.toContain("\u200b");
    expect(shown.startsWith("x[U+200B]")).toBe(true);
    // Few rows stay as they are.
    const few = `x${"\u200b".repeat(MAX_HIDDEN_RUN)}`.repeat(2);
    expect(textForDisplay(few)).toBe(few);
  });
});
