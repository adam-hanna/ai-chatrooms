// The character rules of the hub (`src-tauri/src/hub/validate.rs`,
// `docs/design.md` section 5.3), for the text that the timeline shows.
//
// The hub checks the raw body. Markdown then decodes entities (`&#x202E;`),
// so the text that the human sees can hold characters that the hub refuses,
// or long rows of hidden characters. The timeline applies the same rules to
// the text that it shows, and shows each such character as `[U+XXXX]`.
// `hubCharacters.test.ts` reads `validate.rs` and fails when the lists or the
// limits here differ from it.

/** A range of code points, both ends included. */
export type CodeRange = readonly [number, number];

/**
 * The refused characters other than the control characters (`refused` in
 * `validate.rs`). Each control character (general category Cc) is refused,
 * except tab, line feed, carriage return and form feed.
 */
export const REFUSED_RANGES: readonly CodeRange[] = [
  [0x202a, 0x202e],
  [0x2066, 0x2069],
  [0x2028, 0x2028],
  [0x2029, 0x2029],
  [0xe0000, 0xe007f],
  [0xfff9, 0xfffb],
  [0x206a, 0x206f],
];

/** The permitted control characters. */
export const PERMITTED_CONTROLS: readonly number[] = [0x09, 0x0a, 0x0d, 0x0c];

/**
 * The invisible characters other than white space and Cc (`is_invisible` in
 * `validate.rs`): the general category Cf and Default_Ignorable_Code_Point
 * of Unicode 16.0.
 */
export const INVISIBLE_RANGES: readonly CodeRange[] = [
  [0x00ad, 0x00ad],
  [0x0600, 0x0605],
  [0x061c, 0x061c],
  [0x06dd, 0x06dd],
  [0x070f, 0x070f],
  [0x0890, 0x0891],
  [0x08e2, 0x08e2],
  [0x180e, 0x180e],
  [0x200b, 0x200f],
  [0x202a, 0x202e],
  [0x2060, 0x2064],
  [0x2066, 0x206f],
  [0xfeff, 0xfeff],
  [0xfff9, 0xfffb],
  [0x110bd, 0x110bd],
  [0x110cd, 0x110cd],
  [0x13430, 0x1343f],
  [0x1bca0, 0x1bca3],
  [0x1d173, 0x1d17a],
  [0xe0001, 0xe0001],
  [0xe0020, 0xe007f],
  [0x034f, 0x034f],
  [0x115f, 0x1160],
  [0x17b4, 0x17b5],
  [0x180b, 0x180d],
  [0x180f, 0x180f],
  [0x2065, 0x2065],
  [0x3164, 0x3164],
  [0xfe00, 0xfe0f],
  [0xffa0, 0xffa0],
  [0xfff0, 0xfff8],
  [0xe0000, 0xe0000],
  [0xe0002, 0xe001f],
  [0xe0080, 0xe0fff],
];

/** The blank letters (`is_blank`): they show nothing, as white space, and are not hidden. */
export const BLANK_LETTERS: readonly number[] = [0x2800, 0x16fe4];

/** The most hidden characters in one row, plus one for each line feed (`MAX_HIDDEN_RUN`). */
export const MAX_HIDDEN_RUN = 8;

/** The most hidden characters in a body more than its visible ones (`MAX_EXTRA_HIDDEN`). */
export const MAX_EXTRA_HIDDEN = 64;

/** The most combining marks on one base character that show as they are. */
export const MAX_MARKS = 4;

const WHITE_SPACE = /\p{White_Space}/u;

function rangeClass(ranges: readonly CodeRange[]): string {
  return ranges.map(([low, high]) => `\\u{${low.toString(16)}}-\\u{${high.toString(16)}}`).join("");
}

/**
 * Each character that a rule below can change: a refused character (the
 * control characters other than tab, line feed, form feed and carriage
 * return, and `REFUSED_RANGES`), an invisible character (`INVISIBLE_RANGES`)
 * and a combining mark.
 */
const AFFECTED = new RegExp(
  `[\\u{0}-\\u{8}\\u{b}\\u{e}-\\u{1f}\\u{7f}-\\u{9f}${rangeClass(REFUSED_RANGES)}${rangeClass(INVISIBLE_RANGES)}\\p{M}]`,
  "u",
);
const CONTROL = /\p{Cc}/u;
const MARK = /\p{M}/u;

function inRanges(code: number, ranges: readonly CodeRange[]): boolean {
  return ranges.some(([low, high]) => code >= low && code <= high);
}

function isWhiteSpace(char: string): boolean {
  return WHITE_SPACE.test(char);
}

/** True when the hub refuses `char` in a body (`refused(c).is_some()`). */
export function isRefused(char: string): boolean {
  const code = char.codePointAt(0) ?? 0;
  if (PERMITTED_CONTROLS.includes(code)) {
    return false;
  }
  return CONTROL.test(char) || inRanges(code, REFUSED_RANGES);
}

/** True when `char` shows no glyph of its own (`is_invisible`). */
export function isInvisible(char: string): boolean {
  const code = char.codePointAt(0) ?? 0;
  return (
    isWhiteSpace(char) ||
    CONTROL.test(char) ||
    inRanges(code, INVISIBLE_RANGES) ||
    BLANK_LETTERS.includes(code)
  );
}

/** True when `char` is hidden: invisible, permitted, not white space, not a blank letter. */
export function isHidden(char: string): boolean {
  const code = char.codePointAt(0) ?? 0;
  return (
    isInvisible(char) && !isWhiteSpace(char) && !BLANK_LETTERS.includes(code) && !isRefused(char)
  );
}

function codePointText(char: string): string {
  const code = char.codePointAt(0) ?? 0;
  return `[U+${code.toString(16).toUpperCase().padStart(4, "0")}]`;
}

/**
 * The texts as the human sees them. `segments` are the texts of one body in
 * the order of the document; the rules apply to them as one text, so that a
 * row of hidden characters cannot hide in many small texts. Each character
 * that the hub refuses shows as `[U+XXXX]`. When a row of hidden characters
 * is longer than the hub permits (`MAX_HIDDEN_RUN`, plus one for each line
 * feed), or the body has more hidden characters than the hub permits
 * (`MAX_EXTRA_HIDDEN` more than visible ones), each hidden character of that
 * row (or of the body) shows as `[U+XXXX]`. A run of more than `MAX_MARKS`
 * combining marks on one character shows as the character and `[+N marks]`,
 * so that the marks cannot paint over other text.
 */
export function forDisplay(segments: readonly string[]): string[] {
  // A text with no refused, hidden or combining character is shown as it is.
  // One precompiled class tests that, so that most text (also text that is
  // not ASCII) skips the loop below.
  if (!segments.some((segment) => AFFECTED.test(segment))) {
    return [...segments];
  }
  const chars: string[] = [];
  const owner: number[] = [];
  segments.forEach((segment, index) => {
    for (const char of segment) {
      chars.push(char);
      owner.push(index);
    }
  });
  const mark = new Uint8Array(chars.length);
  let hidden = 0;
  let visible = 0;
  let row: number[] = [];
  let lineFeeds = 0;
  const endRow = () => {
    if (row.length > MAX_HIDDEN_RUN + lineFeeds) {
      for (const at of row) {
        mark[at] = 1;
      }
    }
    row = [];
    lineFeeds = 0;
  };
  chars.forEach((char, index) => {
    if (isRefused(char)) {
      mark[index] = 1;
    }
    if (isHidden(char)) {
      hidden += 1;
      row.push(index);
    } else if (char === "\n") {
      lineFeeds += 1;
    } else if (!(isWhiteSpace(char) || BLANK_LETTERS.includes(char.codePointAt(0) ?? 0))) {
      endRow();
    }
    if (!isInvisible(char)) {
      visible += 1;
    }
  });
  endRow();
  if (hidden > visible + MAX_EXTRA_HIDDEN) {
    chars.forEach((char, index) => {
      if (isHidden(char)) {
        mark[index] = 1;
      }
    });
  }
  const out = segments.map(() => "");
  let index = 0;
  while (index < chars.length) {
    const char = chars[index] ?? "";
    const segment = owner[index] ?? 0;
    if (mark[index] === 1) {
      out[segment] += codePointText(char);
      index += 1;
      continue;
    }
    out[segment] += char;
    index += 1;
    // The combining marks after this character (not the marked ones).
    let end = index;
    while (end < chars.length && mark[end] !== 1 && MARK.test(chars[end] ?? "")) {
      end += 1;
    }
    const marks = end - index;
    if (marks > MAX_MARKS) {
      out[segment] += `[+${marks} marks]`;
      index = end;
    }
  }
  return out;
}

/** One text as the human sees it (`forDisplay` of one segment). */
export function textForDisplay(text: string): string {
  return forDisplay([text])[0] ?? "";
}
