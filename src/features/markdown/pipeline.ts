// The one Markdown pipeline of the app (docs/design.md, section 8.5). The
// timeline renders a body with it, and the composer reads the text of a draft
// with it, so that the composer finds `@names` exactly where the timeline
// shows text that is not code.
//
// `parseBody` is pure and returns plain data, so that it can run in a Web
// Worker (`parse.worker.ts`) with a time limit (`runner.ts`). Its stages:
//
// 1. `normalizeLines`: a leading byte order mark goes away, NUL becomes
//    U+FFFD, and `\r\n` and a lone `\r` become `\n`. These are the changes
//    that micromark makes before it parses (`micromark/lib/preprocess.js`).
//    After them, the check, the parser, the source slices of `visible.ts` and
//    the composer read the same text with the same offsets.
// 2. `plainReason` (`limits.ts`): a check of the source in one pass. It
//    sends the known slow inputs to plain text before the parser.
// 3. The parser (micromark through `react-markdown`, with GFM).
// 4. `finish`: a walk of the HTML tree with a stack and no recursion. It
//    bounds what React gets: the depth, the count of nodes, the count of
//    table cells and the length of the text. Above a budget the body shows
//    as plain text. Then the display rules of the hub (`hubCharacters.ts`)
//    apply to each text that shows, and the tree becomes plain data
//    (`BodyNode`) with only the elements and properties that the components
//    use.
//
// The time of stage 3 is not bounded by stage 2 for each input: each review
// found more slow paths in micromark. The runner bounds it: a parse that
// takes more than `PARSE_DEADLINE_MS` stops, and the body shows as plain text.

import ReactMarkdown, { type Options } from "react-markdown";
import remarkGfm from "remark-gfm";
import { forDisplay, textForDisplay } from "./hubCharacters";
import { plainReason, type PlainReason as SourceReason } from "./limits";
import { isNode, sourceAsText } from "./visible";

/** Why a body shows as plain text. `time`: the parse took longer than its time limit. */
export type PlainReason = SourceReason | "depth" | "nodes" | "cells" | "text" | "error" | "time";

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

/** The elements that the Markdown can make. `render.tsx` has a component for each. */
export const ALLOWED: ReadonlySet<string> = new Set([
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
]);

/** The properties that the components read. No other property leaves the parser. */
export type BodyProps = {
  href?: string;
  title?: string;
  checked?: boolean;
  align?: string;
  /** A link that the parser made from the text: its address shows once, as its text. */
  autolink?: boolean;
  /** The number of an ordered list item as the source writes it, for example `9.`. */
  number?: string;
};

/** A node of a parsed body, as plain data that a worker can send. */
export type BodyNode =
  | { kind: "element"; tag: string; props: BodyProps; children: BodyNode[] }
  | { kind: "text"; value: string };

/** The result of the pipeline for one body. */
export type ParseOutcome =
  | { kind: "tree"; nodes: BodyNode[]; texts: string[] }
  | { kind: "plain"; reason: PlainReason };

/**
 * The changes that micromark makes to the text before it parses, done once
 * here so that each stage reads the same text: a leading U+FEFF goes away,
 * NUL becomes U+FFFD, and `\r\n` and a lone `\r` become `\n`.
 */
export function normalizeLines(text: string): string {
  let result = text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
  if (result.includes("\0")) {
    result = result.replaceAll("\0", "�");
  }
  return result.includes("\r") ? result.replace(/\r\n?/g, "\n") : result;
}

/** Keeps each address as it is written. The components show an address only as text. */
function keepAddress(url: string): string {
  return url;
}

function pipelineOptions(source: string, finishPlugin: () => (tree: unknown) => void): Options {
  return {
    remarkPlugins: [remarkGfm, sourceAsText(source)],
    rehypePlugins: [finishPlugin],
    // Raw HTML shows as text: the human sees what the agents read.
    skipHtml: false,
    urlTransform: keepAddress,
    children: source,
  };
}

/**
 * Parses `source` (the text after `normalizeLines`). Pure: no React render,
 * no DOM. An error of the parser gives the reason `error`.
 */
export function parseSource(source: string): ParseOutcome {
  const reason = plainReason(source);
  if (reason !== null) {
    return { kind: "plain", reason };
  }
  const result: FinishResult = { over: null, texts: [], nodes: [] };
  try {
    // `ReactMarkdown` is a plain function with no hooks: it parses and runs
    // the plugins at once. `finish` takes the tree and empties it, so the
    // React elements that it then makes are empty.
    ReactMarkdown(pipelineOptions(source, finish(result)));
  } catch {
    return { kind: "plain", reason: "error" };
  }
  if (result.over !== null) {
    return { kind: "plain", reason: result.over };
  }
  return { kind: "tree", nodes: result.nodes, texts: result.texts };
}

/** `parseSource` of the text of a body. */
export function parseBody(body: string): ParseOutcome {
  return parseSource(normalizeLines(body));
}

/** The plain text of a body, as the timeline shows it when it does not format it. */
export function plainText(body: string): string {
  return textForDisplay(normalizeLines(body));
}

/**
 * The texts that the timeline shows outside code for an outcome, in the order
 * of the document. A body that shows as plain text gives its whole text.
 */
export function textsOf(outcome: ParseOutcome, body: string): string[] {
  return outcome.kind === "tree" ? outcome.texts : [plainText(body)];
}

/** `textsOf(parseBody(body))`: the parse runs here, on this thread. */
export function textOutsideCode(body: string): string[] {
  return textsOf(parseBody(body), body);
}

type FinishResult = { over: PlainReason | null; texts: string[]; nodes: BodyNode[] };

/** A text that shows: a text node, or a property that a component shows as text. */
type Shown = { holder: object; key: string; value: string; inCode: boolean };

/** The properties that the components show as text. */
const SHOWN_PROPERTIES = ["href", "title"];

type Step =
  | { kind: "node"; node: unknown; depth: number; inCode: boolean }
  | { kind: "properties"; node: object; inCode: boolean };

/**
 * A rehype plugin, the last one. It walks the tree with a stack, in the order
 * of the document. Above a budget it sets `over`. Else it applies the display
 * rules of the hub to each text that shows, collects the texts outside code
 * for the composer, and copies the tree into `nodes`. Then it empties the
 * tree.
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
      } else {
        const display = forDisplay(shown.map((item) => item.value));
        shown.forEach((item, index) => {
          const value = display[index] ?? item.value;
          Reflect.set(item.holder, item.key, value);
          if (!item.inCode) {
            result.texts.push(value);
          }
        });
        result.nodes = copyChildren(tree);
      }
      if (typeof tree === "object" && tree !== null) {
        Reflect.set(tree, "children", []);
      }
    };
}

/**
 * Copies the children of a hast node into `BodyNode`s. An element that is not
 * in `ALLOWED` gives its children only, in place. A `raw` node (an HTML text)
 * becomes a text. The recursion is at most `maxDepth` deep: the walk above
 * checked the depth before this copy runs.
 */
function copyChildren(node: unknown, into: BodyNode[] = []): BodyNode[] {
  const children = isNode(node) ? Reflect.get(node, "children") : null;
  if (!Array.isArray(children)) {
    return into;
  }
  // HTML permits no text in these elements; the parser puts line feeds there.
  const noText = isNode(node) && TABLE_PARTS.has(String(Reflect.get(node, "tagName")));
  for (const child of children) {
    if (!isNode(child)) {
      continue;
    }
    const value = Reflect.get(child, "value");
    if ((child.type === "text" || child.type === "raw") && typeof value === "string") {
      if (!(noText && value.trim() === "")) {
        into.push({ kind: "text", value });
      }
    } else if (child.type === "element") {
      const tag = Reflect.get(child, "tagName");
      if (typeof tag === "string" && ALLOWED.has(tag)) {
        into.push({ kind: "element", tag, props: propsOf(child), children: copyChildren(child) });
      } else {
        copyChildren(child, into);
      }
    }
  }
  return into;
}

const TABLE_PARTS: ReadonlySet<string> = new Set(["table", "thead", "tbody", "tr"]);

function propsOf(node: object): BodyProps {
  const properties = Reflect.get(node, "properties");
  const props: BodyProps = {};
  if (typeof properties !== "object" || properties === null) {
    return props;
  }
  const href = Reflect.get(properties, "href");
  const title = Reflect.get(properties, "title");
  const checked = Reflect.get(properties, "checked");
  const align = Reflect.get(properties, "align");
  const number = Reflect.get(properties, "dataNumber");
  if (typeof href === "string") {
    props.href = href;
  }
  if (typeof title === "string") {
    props.title = title;
  }
  if (typeof checked === "boolean") {
    props.checked = checked;
  }
  if (typeof align === "string") {
    props.align = align;
  }
  if (Reflect.get(properties, "dataAutolink") === true) {
    props.autolink = true;
  }
  if (typeof number === "string") {
    props.number = number;
  }
  return props;
}
