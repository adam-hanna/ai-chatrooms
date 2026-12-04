// The `@name` mentions of the composer (PRD 4 F4, PRD 11.3). Pure functions:
// no React and no DOM.
//
// The recipients of a human message are the `@names` in its text. The core
// checks the names again and is the authority (`HubError::UnknownMember`).
// These functions only give the user a fast answer in the composer.

/** The reserved name that means each agent (`ALL_MEMBERS` in the core). */
export const ALL_MENTION = "all";

/** The mentions of a text. */
export type Mentions = {
  /** The known names, in the order of their first mention, with no duplicate. */
  recipients: string[];
  /** The names after `@` that are not known, in the same order, with no duplicate. */
  unknown: string[];
};

/** The `@name` at the caret, which the list of names completes. */
export type MentionQuery = {
  /** The index of the `@`. */
  start: number;
  /** The text from the `@` to the caret, without the `@`. */
  query: string;
};

// A character of a name token. Member names are `[a-z0-9-]` (design 2.1), but
// the token also takes other letters, digits, marks and `_`. Thus `@Impl` or a
// name with a look-alike letter is one unknown token, not a short known name
// followed by text.
const NAME_CHAR = /[\p{L}\p{N}\p{M}_-]/u;
const TOKEN = /@([\p{L}\p{N}\p{M}_-]+)/gu;
// A character before `@` that makes the `@` part of a word: an e-mail address
// (`me@host`), a path (`node_modules/@types`) or a second `@`.
const WORD_BEFORE_AT = /[\p{L}\p{N}\p{M}_.%+\-@/\\]/u;

/**
 * Gives the recipients and the unknown names of `text`.
 *
 * `names` holds the names that the human can send to: the agents and `all`.
 * A mention is `@` and a name token, at the start of the text or after a
 * character that is not part of a word. The token ends at the first character
 * that cannot be in a name, so `@impl,` and `@impl.` name `impl`. A token
 * that ends in `-` and is not known names the known name without the `-`
 * (`@impl-- see below`). Text in Markdown code (a code span or a fenced code
 * block) holds no mention, so code such as a decorator is not a recipient.
 */
export function parseMentions(text: string, names: readonly string[]): Mentions {
  const known = new Set(names);
  const recipients: string[] = [];
  const unknown: string[] = [];
  const masked = maskCode(text);
  for (const match of masked.matchAll(TOKEN)) {
    const token = match[1];
    if (token === undefined || !startsMention(masked, match.index)) {
      continue;
    }
    const name = resolve(token, known);
    const list = name === null ? unknown : recipients;
    const value = name ?? token;
    if (!list.includes(value)) {
      list.push(value);
    }
  }
  return { recipients, unknown };
}

/**
 * Gives the mention that the caret is in, or `null`. The caret is in a mention
 * when the text from a valid `@` to the caret has only name characters.
 */
export function mentionAt(text: string, caret: number): MentionQuery | null {
  // Mask the whole text: a code span can close after the caret.
  const masked = maskCode(text).slice(0, caret);
  let index = masked.length - 1;
  while (index >= 0 && NAME_CHAR.test(masked.charAt(index))) {
    index -= 1;
  }
  if (index < 0 || masked.charAt(index) !== "@" || !startsMention(masked, index)) {
    return null;
  }
  return { start: index, query: masked.slice(index + 1) };
}

/** Gives the names that start with `query`, with no difference between cases. */
export function suggestions(names: readonly string[], query: string): string[] {
  const prefix = query.toLowerCase();
  return names.filter((name) => name.toLowerCase().startsWith(prefix));
}

/**
 * Puts `@name ` in place of the mention at the caret. Gives the new text and
 * the new caret, after the space.
 */
export function completeMention(
  text: string,
  mention: MentionQuery,
  caret: number,
  name: string,
): { text: string; caret: number } {
  // Replace the whole token, also the part after the caret.
  let end = caret;
  while (end < text.length && NAME_CHAR.test(text.charAt(end))) {
    end += 1;
  }
  const after = text.slice(end);
  const space = /^\s/.test(after) ? "" : " ";
  const inserted = `@${name}${space}`;
  return {
    text: `${text.slice(0, mention.start)}${inserted}${after}`,
    caret: mention.start + inserted.length + (space === "" ? 1 : 0),
  };
}

function startsMention(text: string, at: number): boolean {
  return at === 0 || !WORD_BEFORE_AT.test(text.charAt(at - 1));
}

function resolve(token: string, known: Set<string>): string | null {
  if (known.has(token)) {
    return token;
  }
  const trimmed = token.replace(/-+$/, "");
  return trimmed.length > 0 && known.has(trimmed) ? trimmed : null;
}

/**
 * Gives `text` with each character of Markdown code replaced by a space, so
 * that the indexes stay the same. It knows fenced code blocks (three or more
 * backticks or tildes, at most three spaces of indent) and code spans (a run
 * of backticks closed by a run of the same length). An open fence with no end
 * runs to the end of the text, as in Markdown. It does not know indented code
 * blocks: an indented `@name` is a mention.
 */
export function maskCode(text: string): string {
  const lines = text.split("\n");
  const out: string[] = [];
  let fence: { char: string; length: number } | null = null;
  let prose: string[] = [];
  const flushProse = () => {
    if (prose.length > 0) {
      out.push(maskCodeSpans(prose.join("\n")));
      prose = [];
    }
  };
  for (const line of lines) {
    const marker = /^ {0,3}(`{3,}|~{3,})/.exec(line)?.[1];
    if (fence === null) {
      // A backtick fence cannot have a backtick in its info text.
      if (marker !== undefined && !(marker[0] === "`" && line.slice(marker.length).includes("`"))) {
        flushProse();
        fence = { char: marker.charAt(0), length: marker.length };
        out.push(blank(line));
      } else {
        prose.push(line);
      }
    } else {
      out.push(blank(line));
      if (
        marker !== undefined &&
        marker.charAt(0) === fence.char &&
        marker.length >= fence.length &&
        line.trim() === marker
      ) {
        fence = null;
      }
    }
  }
  flushProse();
  return out.join("\n");
}

function maskCodeSpans(text: string): string {
  let result = "";
  let index = 0;
  while (index < text.length) {
    const open = text.indexOf("`", index);
    if (open < 0) {
      result += text.slice(index);
      break;
    }
    const run = runLength(text, open);
    const close = findRun(text, open + run, run);
    if (close < 0) {
      // No closing run: the backticks are text.
      result += text.slice(index, open + run);
      index = open + run;
      continue;
    }
    result += text.slice(index, open) + blank(text.slice(open, close + run));
    index = close + run;
  }
  return result;
}

function runLength(text: string, at: number): number {
  let end = at;
  while (text.charAt(end) === "`") {
    end += 1;
  }
  return end - at;
}

/** The index of the next run of exactly `length` backticks from `from`, or -1. */
function findRun(text: string, from: number, length: number): number {
  let index = from;
  while (index < text.length) {
    const at = text.indexOf("`", index);
    if (at < 0) {
      return -1;
    }
    const run = runLength(text, at);
    if (run === length) {
      return at;
    }
    index = at + run;
  }
  return -1;
}

/** Keeps the line feeds, so that the line structure stays. */
function blank(text: string): string {
  return text.replace(/[^\n]/g, " ");
}
