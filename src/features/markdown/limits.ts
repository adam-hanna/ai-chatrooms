// The limits of the Markdown of a body (PRD 12 "Rendering"). A pure function
// with one pass over the text and no regular expression, so that a body
// cannot make the check itself slow.
//
// The Markdown parser and the renderer have inputs that take more than linear
// time or that recurse once for each level of nesting. Measured in jsdom
// before these limits, with 32 KiB bodies: 1200 nested block quotes or 800
// nested lists overflow the stack (the timeline stops); 16 000 nested list
// markers take 122 s; `*a_` repeated takes 4.5 s; 16 000 setext lines take
// 2.2 s; `a]` repeated takes 1.4 s; backtick runs of 62 different lengths
// take 275 ms (each opener with no closer of its length scans to the end). A
// body above a limit shows as plain text.
//
// The pipeline (`pipeline.ts`) gives this check the text after
// `normalizeLines`, so that a lone carriage return cannot end a line for the
// parser and not for the check. The check also ends a line at `\r`, as a
// second guard. It counts indent as micromark does: a tab goes to the next
// multiple of 4 columns, and a form feed is not indent.

/** Why a body shows as plain text, or `null` when it shows as Markdown. */
export type PlainReason = "size" | "nesting" | "markup" | "cells";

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
   * The count of different lengths of backtick runs. A code span needs a
   * closing run of the same length, so an opener with no closer makes the
   * parser read to the end of the paragraph. Real messages use 1, 3 and 4.
   */
  maxBacktickLengths: 6,
  /**
   * The estimate of table cells: for each line, the most `|` of a line up to
   * it. The parser fills each row of a table to the width of its header, so
   * a wide header and many short lines make many cells (a 4 KB body made
   * 496 496 elements). The budget of `pipeline.ts` counts the real cells,
   * but only after the parser made them.
   */
  maxCellEstimate: 8000,
  /**
   * The longest run of link trail characters (`. , : ; ! ? ' " ) ] * _ ~ &
   * <`) after a link start (`www.`, `://`) on the same line. GFM checks the
   * whole run at each such character of a link, so a long run costs its
   * square (32 000 dots after `www.x.example/` took 20 s).
   */
  maxLinkTrail: 32,
  /**
   * The weight of `<!` and `<?` in the markup count. The parser reads an
   * HTML comment, declaration or instruction that does not end to the end of
   * the paragraph, at each such opener.
   */
  htmlOpenerWeight: 20,
  /**
   * The markup count: for each line, 1 plus its nesting (a list item or a
   * quote makes more elements than a line of text); 2 for each emphasis
   * character (`*`, `_`: the parser matches openers and closers, which costs
   * more than linear time for many unmatched ones); 1 for each other
   * character that can start or end an inline element (`~ [ ] < > \` | &`);
   * 3 for each `@`, `:` and `www.`, which can start a link of 3 elements. It
   * bounds the work of the parser. The budget of `pipeline.ts` bounds what
   * the parser makes. A message of 8 KiB of prose with lists, a table and
   * code has a count of about 1500 to 1900.
   */
  maxMarkup: 2000,
} as const;

/** The characters that can start or end an inline element, or a table cell. */
const MARKUP = new Set(["~", "[", "]", "<", ">", "`", "|", "&"]);
const EMPHASIS = new Set(["*", "_"]);
const EMPHASIS_WEIGHT = 2;
const LINK_START = new Set(["@", ":"]);
const LINK_WEIGHT = 3;
const LINK_TRAIL = new Set([
  ".",
  ",",
  ":",
  ";",
  "!",
  "?",
  "'",
  '"',
  ")",
  "]",
  "*",
  "_",
  "~",
  "&",
  "<",
]);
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
  let backticks = 0;
  let widest = 0;
  let cellEstimate = 0;
  const backtickLengths = new Set<number>();
  const endBackticks = (): boolean => {
    if (backticks > 0) {
      backtickLengths.add(backticks);
      backticks = 0;
    }
    return backtickLengths.size > MARKDOWN_LIMITS.maxBacktickLengths;
  };
  let index = 0;
  while (index < body.length) {
    // The start of a line: count its nesting.
    const nesting = lineNesting(body, index);
    if (nesting > MARKDOWN_LIMITS.maxNesting) {
      return "nesting";
    }
    markup += 1 + nesting;
    let pipes = 0;
    let linkOnLine = false;
    let trail = 0;
    // The rest of the line.
    while (index < body.length && !isLineEnd(body.charAt(index))) {
      const c = body.charAt(index);
      if (c === "`") {
        backticks += 1;
      } else if (endBackticks()) {
        return "markup";
      }
      if (c === "w" && body.startsWith("ww.", index + 1)) {
        linkOnLine = true;
      } else if (c === ":" && body.startsWith("//", index + 1)) {
        linkOnLine = true;
      }
      if (LINK_TRAIL.has(c)) {
        trail += 1;
        if (linkOnLine && trail > MARKDOWN_LIMITS.maxLinkTrail) {
          return "markup";
        }
      } else {
        trail = 0;
      }
      if (c === "<" && (body.charAt(index + 1) === "!" || body.charAt(index + 1) === "?")) {
        markup += MARKDOWN_LIMITS.htmlOpenerWeight;
      }
      if (c === "|") {
        pipes += 1;
      }
      if (MARKUP.has(c)) {
        markup += 1;
      } else if (EMPHASIS.has(c)) {
        markup += EMPHASIS_WEIGHT;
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
    if (markup > MARKDOWN_LIMITS.maxMarkup || endBackticks()) {
      return "markup";
    }
    widest = Math.max(widest, pipes);
    cellEstimate += widest;
    if (cellEstimate > MARKDOWN_LIMITS.maxCellEstimate) {
      return "cells";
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
  return next === "" || next === " " || next === "\t" || isLineEnd(next);
}

function isLineEnd(c: string): boolean {
  return c === "\n" || c === "\r";
}

function isDigit(c: string): boolean {
  return c >= "0" && c <= "9" && c.length === 1;
}
