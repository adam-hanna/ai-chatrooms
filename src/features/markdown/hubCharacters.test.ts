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

/** A Rust text without comments, with each run of white space as one space. */
function normalized(text: string): string {
  return text
    .replace(/\/\/.*$/gm, "")
    .replace(/\s+/g, " ")
    .trim();
}

describe("the rules of the hub that `forDisplay` copies (round 3 P2 4)", () => {
  // Each text below is the Rust rule that `hubCharacters.ts` copies by hand.
  // When the hub changes a rule, this test fails: change `forDisplay` and
  // `isRefused`, `isHidden` the same way, then the text here.
  test("refused", () => {
    expect(normalized(rustFunction("refused"))).toBe(
      "fn refused(c: char) -> Option<Refused> { match c { '\\t' | '\\n' | '\\r' | '\\u{c}' => None, '\\u{1b}' => Some(Refused::Escape), c if c.is_control() => Some(Refused::Control), '\\u{202a}'..='\\u{202e}' | '\\u{2066}'..='\\u{2069}' => Some(Refused::Bidi), '\\u{2028}' => Some(Refused::LineSeparator), '\\u{2029}' => Some(Refused::ParagraphSeparator), '\\u{e0000}'..='\\u{e007f}' => Some(Refused::Tag), '\\u{fff9}'..='\\u{fffb}' => Some(Refused::Annotation), '\\u{206a}'..='\\u{206f}' => Some(Refused::DeprecatedFormat), _ => None, }",
    );
  });

  test("is_invisible has only the white space, control and range parts", () => {
    const body = normalized(rustFunction("is_invisible"));
    expect(
      body.startsWith(
        "fn is_invisible(c: char) -> bool { c.is_whitespace() || c.is_control() || matches!( c,",
      ),
    ).toBe(true);
    expect(body.endsWith(") || is_blank(c)")).toBe(true);
    // Between them, only `'\u{X}'` ranges and `|`.
    const ranges = body.slice(
      body.indexOf("matches!( c,") + "matches!( c,".length,
      body.lastIndexOf(") || is_blank(c)"),
    );
    expect(
      ranges.replace(/'\\u\{[0-9a-f]+\}'(?:\.\.='\\u\{[0-9a-f]+\}')?/g, "").replace(/[\s|]/g, ""),
    ).toBe("");
  });

  test("is_blank and is_hidden", () => {
    expect(normalized(rustFunction("is_blank"))).toBe(
      "fn is_blank(c: char) -> bool { matches!(c, '\\u{2800}' | '\\u{16fe4}')",
    );
    expect(normalized(rustFunction("is_hidden"))).toBe(
      "fn is_hidden(c: char) -> bool { is_invisible(c) && !c.is_whitespace() && !is_blank(c) && refused(c).is_none()",
    );
  });

  test("the row rule and the total rule", () => {
    const source = normalized(validateSource);
    expect(source).toContain(
      "let mut end_row = |row: &LongRow| { if row.hidden > MAX_HIDDEN_RUN + row.line_feeds { long_rows.push(*row); } };",
    );
    expect(source).toContain(
      "for (index, c) in body.chars().enumerate() { if is_hidden(c) { row.hidden += 1; } else if c == '\\n' { row.line_feeds += 1; } else if !(c.is_whitespace() || is_blank(c)) { end_row(&row); row = LongRow { start: index + 1, hidden: 0, line_feeds: 0, }; } }",
    );
    expect(source).toContain(
      "let hidden = body.chars().filter(|c| is_hidden(*c)).count(); let visible = body.chars().filter(|c| !is_invisible(*c)).count(); if hidden <= visible + MAX_EXTRA_HIDDEN { return None; }",
    );
  });
});
