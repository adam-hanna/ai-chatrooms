// A test helper for the rule "the human sees each character that the agents
// read" (PRD 12 "Rendering"). It compares the words of a source body with
// the words of the rendered DOM. Each word of the source must show at least
// as many times in the DOM. The app does not import this file.
//
// A word is a run of letters and digits. The Markdown syntax (`* _ # > |`
// and so on) holds no words. The helper takes away from the source the parts
// that are syntax but have letters or digits: the number of an ordered list
// item, a task box `[x]`, and an entity (`&amp;`, `&#x202E;`), which shows
// as its character. The DOM shows an address percent-encoded (`%20`): the
// helper decodes it before it counts.

import { lineNesting } from "./limits";
import { normalizeLines } from "./pipeline";

const WORD = /[\p{L}\p{N}]+/gu;
const ENTITY = /&(?:#[xX][0-9a-fA-F]+|#[0-9]+|[A-Za-z][A-Za-z0-9]*);/g;

function count(text: string): Map<string, number> {
  const words = new Map<string, number>();
  for (const match of text.matchAll(WORD)) {
    words.set(match[0], (words.get(match[0]) ?? 0) + 1);
  }
  return words;
}

/** The source without its container markers, task boxes and entities. */
function sourceText(body: string): string {
  return normalizeLines(body)
    .split("\n")
    .map((line) => {
      let rest = line;
      // Take away each container marker at the start of the line.
      while (lineNesting(rest, 0) > 0) {
        const match = /^[ \t]*(?:>|[-+*]|[0-9]{1,9}[.)])(?=[ \t]|$)/.exec(rest);
        if (match === null) {
          break;
        }
        rest = rest.slice(match[0].length);
      }
      return rest.replace(/^[ \t]*\[[ xX]\](?=[ \t])/, "");
    })
    .join("\n")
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

const BLOCK = "p, li, td, th, pre, blockquote, section, article, header, div";

/**
 * The text of each text node under `root`, joined in two ways. `textContent`
 * joins two table cells with no space ("ab"), which makes one word of two.
 * `inBlock` joins the texts of one block with no space, as the human reads
 * them (a link can start in the middle of a word: `xa@b.example`), and the
 * texts of two blocks with a space. `spaced` puts a space between each two
 * texts (two links can touch: `<https://a.example>www.b.example`). A word
 * shows when one of the two has it, or when it is a part of a longer word of
 * `inBlock` (Markdown takes away brackets, so `a[x](u)` shows as `ax`).
 */
function domTexts(root: Element): { inBlock: string; spaced: string } {
  let inBlock = "";
  let spaced = "";
  let block: Element | null = null;
  const walker = root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
    const here = node.parentElement?.closest(BLOCK) ?? null;
    const text = node.textContent ?? "";
    inBlock += (here === block ? "" : " ") + text;
    spaced += ` ${text}`;
    block = here;
  }
  return { inBlock, spaced };
}

/** The words of `body` that the DOM under `root` does not show (each word once). */
export function missingWords(body: string, root: Element): string[] {
  const source = count(sourceText(body));
  const texts = domTexts(root);
  const blockText = decodePercent(texts.inBlock);
  const inBlock = count(blockText);
  const spaced = count(decodePercent(texts.spaced));
  const missing: string[] = [];
  for (const [word, times] of source) {
    const parts = blockText.split(word).length - 1;
    if (Math.max(inBlock.get(word) ?? 0, spaced.get(word) ?? 0, parts) < times) {
      missing.push(word);
    }
  }
  return missing;
}
