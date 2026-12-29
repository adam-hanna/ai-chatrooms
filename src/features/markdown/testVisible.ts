// A test helper for the rule "the human sees each character that the agents
// read" (PRD 12 "Rendering"). It compares the words of a source body with
// the words of the rendered DOM. Each word of the source must show at least
// as many times in the DOM. The app does not import this file.
//
// A word is a run of letters and digits. The Markdown syntax (`* _ # > |`
// and so on) holds no words. The helper takes away from the source only the
// syntax that has letters or digits and that shows in another form: a task
// box `[x]` (it shows as a box) and an entity (`&amp;`, `&#x202E;`, which
// shows as its character). It keeps the numbers of ordered list items: the
// timeline must show them as the source writes them. The DOM shows an
// address percent-encoded (`%20`): the helper decodes it before it counts.
// The note of a plain body (`.md-note`) is the text of the app, not of the
// body, so it does not count.
//
// A word of the source counts at a place in the DOM text where it is a whole
// word: at each end, a character that is not a letter or a digit, the end of
// the text, or the edge of a text node (a link can start in the middle of a
// word, and Markdown takes away brackets, so `a[x](u)` shows as `a` and a
// link `x` that touch). A word that is only a part of a longer word in one
// text node does not count.

const WORD = /[\p{L}\p{N}]+/gu;
const WORD_CHAR = /[\p{L}\p{N}]/u;
const ENTITY = /&(?:#[xX][0-9a-fA-F]+|#[0-9]+|[A-Za-z][A-Za-z0-9]*);/g;
const BLOCK = "p, li, td, th, pre, blockquote, section, article, header, div, ol, ul";

function count(text: string): Map<string, number> {
  const words = new Map<string, number>();
  for (const match of text.matchAll(WORD)) {
    words.set(match[0], (words.get(match[0]) ?? 0) + 1);
  }
  return words;
}

/** The source without its task boxes and entities, with the line ends of the pipeline. */
function sourceText(body: string): string {
  return body
    .replace(/^\ufeff/, "")
    .replace(/\r\n?/g, "\n")
    .replace(/^((?:[ \t>]*(?:[-+*]|[0-9]{1,9}[.)])[ \t]+)+)\[[ xX]\](?=[ \t])/gm, "$1")
    .replace(ENTITY, " ");
}

/** Decodes each run of `%XX` that is valid UTF-8. */
function decodePercent(text: string): string {
  return text.replace(/(?:%[0-9A-Fa-f]{2})+/g, (run) => {
    try {
      return decodeURIComponent(run);
    } catch {
      return run;
    }
  });
}

/**
 * The text of the text nodes under `root`, without the note of a plain body,
 * and the places where a text node starts or ends. Two blocks get a space
 * between them (`textContent` joins two table cells with no space).
 */
function domText(root: Element): { text: string; edges: Set<number> } {
  let text = "";
  const edges = new Set<number>();
  let block: Element | null = null;
  const walker = root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
    const parent = node.parentElement;
    if (parent === null || parent.closest(".md-note") !== null) {
      continue;
    }
    const here = parent.closest(BLOCK);
    if (here !== block) {
      text += " ";
    }
    block = here;
    const value = decodePercent(node.textContent ?? "");
    edges.add(text.length);
    text += value;
    edges.add(text.length);
  }
  return { text, edges };
}

/** The count of places in `text` where `word` is a whole word (see the top of this file). */
function wholeWordCount(text: string, edges: ReadonlySet<number>, word: string): number {
  let found = 0;
  let from = 0;
  for (let at = text.indexOf(word, from); at >= 0; at = text.indexOf(word, from)) {
    const end = at + word.length;
    const before = at === 0 || edges.has(at) || !WORD_CHAR.test(text.charAt(at - 1));
    const after = end === text.length || edges.has(end) || !WORD_CHAR.test(text.charAt(end));
    if (before && after) {
      found += 1;
      from = end;
    } else {
      from = at + 1;
    }
  }
  return found;
}

/** The words of `body` that the DOM under `root` does not show (each word once). */
export function missingWords(body: string, root: Element): string[] {
  const { text, edges } = domText(root);
  const missing: string[] = [];
  for (const [word, times] of count(sourceText(body))) {
    if (wholeWordCount(text, edges, word) < times) {
      missing.push(word);
    }
  }
  return missing;
}
