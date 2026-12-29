// The `@name` mentions of the composer (PRD 4 F4, PRD 11.3). Pure functions:
// no React and no DOM.
//
// The recipients of a human message are the `@names` in the text that the
// timeline shows outside code. The composer reads the draft with the same
// Markdown pipeline as the timeline (`textOutsideCode`), so the two cannot
// disagree about where code starts and ends. The core checks the names again
// and is the authority (`HubError::UnknownMember`).

import { textOutsideCode } from "../markdown/pipeline";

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
// A character after the token that makes it part of a word: a package scope
// (`@types/node`) or an e-mail address (`@me@host`).
const WORD_AFTER_TOKEN = /[/@]/;

/**
 * Gives the recipients and the unknown names of `text`.
 *
 * `names` holds the names that the human can send to: the agents and `all`.
 * A mention is `@` and a name token in the text that the timeline shows
 * outside code, at the start of a text or after a character that is not part
 * of a word, and not followed by `/` or `@`. The token ends at the first
 * character that cannot be in a name, so `@impl,` and `@impl.` name `impl`.
 * A token that ends in `-` and is not known names the known name without the
 * `-` (`@impl-- see below`).
 */
export function parseMentions(text: string, names: readonly string[]): Mentions {
  return mentionsIn(textOutsideCode(text), names);
}

/**
 * The mentions in `texts`: the texts that the timeline shows outside code
 * (`textsOf` of an outcome of the pipeline). `parseMentions` gives the texts
 * of a parse on this thread; the composer gives those of the worker.
 */
export function mentionsIn(texts: readonly string[], names: readonly string[]): Mentions {
  const known = new Set(names);
  const recipients: string[] = [];
  const unknown: string[] = [];
  for (const segment of texts) {
    for (const token of tokensOf(segment)) {
      const name = resolve(token, known);
      const list = name === null ? unknown : recipients;
      const value = name ?? token;
      if (!list.includes(value)) {
        list.push(value);
      }
    }
  }
  return { recipients, unknown };
}

/** The name tokens of the mentions in one text. */
export function tokensOf(segment: string): string[] {
  const tokens: string[] = [];
  for (const match of segment.matchAll(TOKEN)) {
    const token = match[1];
    if (token === undefined) {
      continue;
    }
    const after = segment.charAt(match.index + match[0].length);
    if (startsMention(segment, match.index) && !WORD_AFTER_TOKEN.test(after)) {
      tokens.push(token);
    }
  }
  return tokens;
}

/**
 * Tells if an unknown token is probably a wrong spelling of a member name:
 * the same name in another case, or a name of 4 or more characters at most 2
 * edits away (`@reviwer`). Such a token gets a warning. Other unknown tokens
 * (`@5pm`) are only listed as "not a member".
 */
export function likelyMeant(token: string, names: readonly string[]): string | null {
  const lower = token.toLowerCase();
  for (const name of names) {
    if (name.toLowerCase() === lower) {
      return name;
    }
  }
  for (const name of names) {
    if (
      name.length >= 4 &&
      Math.abs(name.length - lower.length) <= 2 &&
      editDistance(lower, name) <= 2
    ) {
      return name;
    }
  }
  return null;
}

/** The Levenshtein distance of two short texts. */
function editDistance(a: string, b: string): number {
  let previous = Array.from({ length: b.length + 1 }, (_, index) => index);
  for (let i = 1; i <= a.length; i += 1) {
    const current = [i];
    for (let j = 1; j <= b.length; j += 1) {
      const cost = a.charAt(i - 1) === b.charAt(j - 1) ? 0 : 1;
      current.push(
        Math.min((previous[j] ?? 0) + 1, (current[j - 1] ?? 0) + 1, (previous[j - 1] ?? 0) + cost),
      );
    }
    previous = current;
  }
  return previous[b.length] ?? 0;
}

/**
 * Gives the mention that the caret is in, or `null`. The caret is in a mention
 * when the text from a valid `@` to the caret has only name characters. The
 * list of names opens also in code: the "To" line of the composer then shows
 * that the name is not a recipient.
 */
export function mentionAt(text: string, caret: number): MentionQuery | null {
  const before = text.slice(0, caret);
  let index = before.length - 1;
  while (index >= 0 && NAME_CHAR.test(before.charAt(index))) {
    index -= 1;
  }
  if (index < 0 || before.charAt(index) !== "@" || !startsMention(before, index)) {
    return null;
  }
  return { start: index, query: before.slice(index + 1) };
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
  // A loop, not `/-+$/`: that expression takes quadratic time on a long run of `-`.
  let end = token.length;
  while (end > 0 && token.charAt(end - 1) === "-") {
    end -= 1;
  }
  const trimmed = token.slice(0, end);
  return trimmed.length > 0 && known.has(trimmed) ? trimmed : null;
}
