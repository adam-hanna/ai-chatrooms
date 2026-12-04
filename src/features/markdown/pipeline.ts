// The one Markdown pipeline of the app. The timeline renders a body with it
// (`Markdown.tsx`), and the composer reads the text of a draft with it
// (`textOutsideCode`), so that the composer finds `@names` exactly where the
// timeline shows text that is not code.
//
// Each stage has a budget, so that each accepted body has a bounded cost:
//
// 1. `normalizeLines`: `\r\n` and a lone `\r` become `\n`, once. The check,
//    the parser and the composer read the same lines.
// 2. `plainReason` (`limits.ts`): a check of the source in one pass, before
//    the parser. It bounds the work of the parser.
// 3. `finish`: a walk of the HTML tree after the parser and before React,
//    with a stack and no recursion. It bounds what React gets: the depth, the
//    count of nodes, the count of table cells and the length of the text.
//    Above a budget the body shows as plain text.
// 4. The display rules of the hub (`hubCharacters.ts`) on each text that
//    shows.

import type { ReactElement } from "react";
import ReactMarkdown, { type Components, type Options } from "react-markdown";
import remarkGfm from "remark-gfm";
import { forDisplay, textForDisplay } from "./hubCharacters";
import { plainReason, type PlainReason as SourceReason } from "./limits";
import { isNode, sourceAsText } from "./visible";

/** Why a body shows as plain text. */
export type PlainReason = SourceReason | "depth" | "nodes" | "cells" | "text" | "error";

/** The budgets of the HTML tree. A body above one of them shows as plain text. */
export const RENDER_BUDGET = {
  /** The deepest element. The source check allows 8 levels of lists and quotes. */
  maxDepth: 32,
  /** Elements and texts. The time of a render follows this count. */
  maxNodes: 2000,
  /** Table cells after the parser fills each row to the width of the table. */
  maxCells: 600,
  /** Characters of text and of shown addresses, after references are expanded. */
  maxText: 40_000,
} as const;

/** The elements that the Markdown can make. `Markdown.tsx` has a component for each. */
export const ALLOWED: readonly string[] = [
  "a",
  "blockquote",
  "br",
  "code",
  "del",
  "em",
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
  "hr",
  "input",
  "li",
  "ol",
  "p",
  "pre",
  "strong",
  "table",
  "tbody",
  "td",
  "th",
  "thead",
  "tr",
  "ul",
];

/**
 * Keeps each address as it is written. The components show an address only
 * as text and never put it in an attribute, so no address can run code or
 * load a resource. The text shows the human the real address.
 */
function keepAddress(url: string): string {
  return url;
}

/** `\r\n` and a lone `\r` become `\n`. micromark ends a line at each of them. */
export function normalizeLines(text: string): string {
  return text.includes("\r") ? text.replace(/\r\n?/g, "\n") : text;
}

function pipelineOptions(source: string): Options {
  return {
    remarkPlugins: [remarkGfm, sourceAsText(source)],
    allowedElements: ALLOWED,
    unwrapDisallowed: true,
    // Raw HTML shows as text: the human sees what the agents read.
    skipHtml: false,
    urlTransform: keepAddress,
  };
}

/** The result of the pipeline for one body. */
export type BodyResult =
  | { kind: "markdown"; element: ReactElement; texts: string[] }
  | { kind: "plain"; reason: PlainReason; text: string };

/**
 * Runs the pipeline for `body`. `components` are the components of the
 * timeline; the composer passes none. `ReactMarkdown` is a plain function with
 * no hooks: it parses, runs the plugins and makes React elements at once. An
 * error of the parser goes to the caller (the timeline has an error boundary
 * for each body).
 */
export function processBody(body: string, components?: Components): BodyResult {
  const source = normalizeLines(body);
  const reason = plainReason(source);
  if (reason !== null) {
    return plainResult(source, reason);
  }
  const result: FinishResult = { over: null, texts: [] };
  const element = ReactMarkdown({
    ...pipelineOptions(source),
    rehypePlugins: [finish(result)],
    components: components ?? null,
    children: source,
  });
  if (result.over !== null) {
    return plainResult(source, result.over);
  }
  return { kind: "markdown", element, texts: result.texts };
}

function plainResult(source: string, reason: PlainReason): BodyResult {
  return { kind: "plain", reason, text: textForDisplay(source) };
}

/** The plain text of a body, as the timeline shows it when it does not format it. */
export function plainText(body: string): string {
  return textForDisplay(normalizeLines(body));
}

/**
 * The texts that the timeline shows outside code for `body`, in the order of
 * the document: each text that is not in a `code` element, and each address
 * and title that the components show as text. A body that shows as plain
 * text gives its whole text.
 */
export function textOutsideCode(body: string): string[] {
  try {
    const result = processBody(body);
    return result.kind === "plain" ? [result.text] : result.texts;
  } catch {
    // The timeline shows such a body as plain text (its error boundary).
    return [plainText(body)];
  }
}

type FinishResult = { over: PlainReason | null; texts: string[] };

/** A text that shows: a text node, or a property that a component shows as text. */
type Shown = { holder: object; key: string; value: string; inCode: boolean };

/** The properties that the components show as text. */
const SHOWN_PROPERTIES = ["href", "title"];

type Step =
  | { kind: "node"; node: unknown; depth: number; inCode: boolean }
  | { kind: "properties"; node: object; inCode: boolean };

/**
 * A rehype plugin, the last one. It walks the tree with a stack, in the order
 * of the document. Above a budget it empties the tree and sets `over`. Else
 * it applies the display rules of the hub to each text that shows, and
 * collects the texts outside code for the composer.
 */
function finish(result: FinishResult) {
  return () =>
    (tree: unknown): void => {
      const shown: Shown[] = [];
      let nodes = 0;
      let cells = 0;
      let text = 0;
      let over: PlainReason | null = null;
      const stack: Step[] = [{ kind: "node", node: tree, depth: 0, inCode: false }];
      for (let step = stack.pop(); step !== undefined && over === null; step = stack.pop()) {
        if (step.kind === "properties") {
          const properties = Reflect.get(step.node, "properties");
          if (typeof properties !== "object" || properties === null) {
            continue;
          }
          for (const key of SHOWN_PROPERTIES) {
            const value = Reflect.get(properties, key);
            const hiddenAddress =
              key === "href" && Reflect.get(properties, "dataAutolink") === true;
            if (typeof value === "string" && !hiddenAddress) {
              shown.push({ holder: properties, key, value, inCode: step.inCode });
              text += value.length;
            }
          }
          continue;
        }
        const node = step.node;
        if (!isNode(node)) {
          continue;
        }
        nodes += 1;
        if (step.depth > RENDER_BUDGET.maxDepth) {
          over = "depth";
        } else if (nodes > RENDER_BUDGET.maxNodes) {
          over = "nodes";
        }
        if (node.type === "text" || node.type === "raw") {
          const value = Reflect.get(node, "value");
          if (typeof value === "string") {
            shown.push({ holder: node, key: "value", value, inCode: step.inCode });
            text += value.length;
            if (text > RENDER_BUDGET.maxText) {
              over = "text";
            }
          }
          continue;
        }
        const tagName = Reflect.get(node, "tagName");
        if (tagName === "td" || tagName === "th") {
          cells += 1;
          if (cells > RENDER_BUDGET.maxCells) {
            over = "cells";
          }
        }
        const inCode = step.inCode || tagName === "code";
        // The properties after the children: a link shows its text, then its address.
        if (node.type === "element") {
          stack.push({ kind: "properties", node, inCode });
        }
        const children = Reflect.get(node, "children");
        if (Array.isArray(children)) {
          for (let index = children.length - 1; index >= 0; index -= 1) {
            stack.push({ kind: "node", node: children[index], depth: step.depth + 1, inCode });
          }
        }
      }
      if (over !== null) {
        result.over = over;
        if (typeof tree === "object" && tree !== null) {
          Reflect.set(tree, "children", []);
        }
        return;
      }
      const display = forDisplay(shown.map((item) => item.value));
      shown.forEach((item, index) => {
        const value = display[index] ?? item.value;
        Reflect.set(item.holder, item.key, value);
        if (!item.inCode) {
          result.texts.push(value);
        }
      });
    };
}
