// The limits of the Markdown of a body (PRD 12 "Rendering"). A pure function
// with one pass over the text and no regular expression, so that a body
// cannot make the check itself slow.
//
// The Markdown parser and the renderer have inputs that take more than linear
// time or that recurse once for each level of nesting. Measured in jsdom
// before these limits, with 32 KiB bodies: 1200 nested block quotes or 800
// nested lists overflow the stack (the timeline stops); 16 000 nested list
// markers take 122 s; `*a_` repeated takes 4.5 s; 16 000 setext lines take
// 2.2 s; `a]` repeated takes 1.4 s. A body above a limit shows as plain text.

/** Why a body shows as plain text, or `null` when it shows as Markdown. */
export type PlainReason = "size" | "nesting" | "markup";

export const MARKDOWN_LIMITS = {
  /** The hub limit is 32 KiB of UTF-8. A longer text is not a valid body. */
  maxChars: 32 * 1024,
  /**
   * Block quote and list levels on one line. Each list marker and each `>`
   * counts as one level, and each 2 columns of indent before the first marker
   * count as one more (a nested list needs at least 2 columns of indent for
   * each level). Real messages use at most 4 or 5 levels.
   */
  maxNesting: 8,
  /** The longest run of one emphasis character (`*`, `_`, `~`) or bracket. */
  maxRun: 16,
  /**
   * The markup count: for each line, 1 plus its nesting (a list item or a
   * quote makes more elements than a line of text); 1 for each character
   * that can start or end an inline element (`* _ ~ [ ] < > \` | &`); 3 for
   * each `@`, `:` and `www.`, which can start a link of 3 elements. It
   * bounds the count of elements and the work of the inline parser. A
   * message of 8 KiB of prose with lists and code has a count of about 600
   * to 1200.
   */
  maxMarkup: 2000,
} as const;

/** The characters that can start or end an inline element, or a table cell. */
const MARKUP = new Set(["*", "_", "~", "[", "]", "<", ">", "`", "|", "&"]);
const LINK_START = new Set(["@", ":"]);
const LINK_WEIGHT = 3;
const RUN = new Set(["*", "_", "~", "[", "]"]);

/**
 * Tells if `body` must show as plain text, and why. It reads each character
 * once. It does not know code blocks: markup in code counts as markup. This
 * is on purpose. A check that skips code must agree with the parser about
 * where code starts and ends, and a body can make the two disagree.
 */
export function plainReason(body: string): PlainReason | null {
  if (body.length > MARKDOWN_LIMITS.maxChars) {
    return "size";
  }
  let markup = 0;
  let runChar = "";
  let run = 0;
  let index = 0;
  while (index < body.length) {
    // The start of a line: count its nesting.
    const nesting = lineNesting(body, index);
    if (nesting > MARKDOWN_LIMITS.maxNesting) {
      return "nesting";
    }
    markup += 1 + nesting;
    // The rest of the line.
    while (index < body.length && body.charAt(index) !== "\n") {
      const c = body.charAt(index);
      if (MARKUP.has(c)) {
        markup += 1;
      } else if (LINK_START.has(c) || (c === "w" && body.startsWith("ww.", index + 1))) {
        markup += LINK_WEIGHT;
      }
      if (RUN.has(c)) {
        run = c === runChar ? run + 1 : 1;
        runChar = c;
        if (run > MARKDOWN_LIMITS.maxRun) {
          return "markup";
        }
      } else {
        runChar = "";
        run = 0;
      }
      index += 1;
    }
    if (markup > MARKDOWN_LIMITS.maxMarkup) {
      return "markup";
    }
    runChar = "";
    run = 0;
    index += 1;
  }
  return null;
}

/**
 * The nesting of the line that starts at `start`: the count of container
 * markers at its start, plus half the white space before the last marker
 * that is more than one space for each gap between two markers. A nested
 * list needs at least 2 columns of indent for each level, also after a `>`,
 * so the value is never less than the real nesting. It reads only the
 * markers and the white space between them.
 */
export function lineNesting(body: string, start: number): number {
  let index = start;
  let markers = 0;
  let space = 0;
  let spaceBeforeLast = 0;
  for (;;) {
    let column = 0;
    while (index < body.length) {
      const c = body.charAt(index);
      if (c === " ") {
        column += 1;
      } else if (c === "\t") {
        column += 4 - (column % 4);
      } else {
        break;
      }
      index += 1;
    }
    space += column;
    const width = markerWidth(body, index);
    if (width === 0) {
      break;
    }
    spaceBeforeLast = space;
    markers += 1;
    index += width;
  }
  if (markers === 0) {
    return 0;
  }
  const indent = Math.max(0, spaceBeforeLast - (markers - 1));
  return markers + Math.floor(indent / 2);
}

/** The width of the container marker at `index` (`>`, `-`, `+`, `*`, `1.`, `1)`), or 0. */
function markerWidth(body: string, index: number): number {
  const c = body.charAt(index);
  if (c === ">") {
    return 1;
  }
  if ((c === "-" || c === "+" || c === "*") && endsMarker(body.charAt(index + 1))) {
    return 1;
  }
  let digits = 0;
  while (digits < 10 && isDigit(body.charAt(index + digits))) {
    digits += 1;
  }
  const after = body.charAt(index + digits);
  if (
    digits >= 1 &&
    digits <= 9 &&
    (after === "." || after === ")") &&
    endsMarker(body.charAt(index + digits + 1))
  ) {
    return digits + 1;
  }
  return 0;
}

function endsMarker(next: string): boolean {
  return next === "" || next === " " || next === "\t" || next === "\n";
}

function isDigit(c: string): boolean {
  return c >= "0" && c <= "9" && c.length === 1;
}
