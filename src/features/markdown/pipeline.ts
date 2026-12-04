// The one Markdown pipeline of the app. The timeline renders a body with it
// (`Markdown.tsx`), and the composer reads the text of a draft with it
// (`textOutsideCode`), so that the composer finds `@names` exactly where the
// timeline shows text that is not code.

import ReactMarkdown, { type Options } from "react-markdown";
import remarkGfm from "remark-gfm";
import { type PlainReason, plainReason } from "./limits";
import { markHidden, showHidden, sourceAsText } from "./visible";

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
  "img",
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

/** The options of `react-markdown` for `body`, without the components. */
export function pipelineOptions(body: string): Options {
  return {
    remarkPlugins: [remarkGfm, sourceAsText(body)],
    rehypePlugins: [markHidden],
    allowedElements: ALLOWED,
    unwrapDisallowed: true,
    // Raw HTML shows as text: the human sees what the agents read.
    skipHtml: false,
    urlTransform: keepAddress,
  };
}

/** How a body shows: as Markdown, or as plain text and why. */
export type BodyForm = { kind: "markdown" } | { kind: "plain"; reason: PlainReason };

export function bodyForm(body: string): BodyForm {
  const reason = plainReason(body);
  return reason === null ? { kind: "markdown" } : { kind: "plain", reason };
}

/** The plain text of a body that shows as plain text. */
export function plainText(body: string): string {
  return showHidden(body);
}

/**
 * True when the parser made the address of a link from its text
 * (`https://x`, `www.x`, `a@b.example`). The link then shows its address
 * once, as its text.
 */
export function addressFromText(href: string, text: unknown): boolean {
  return (
    typeof text === "string" &&
    (href === text || href === `http://${text}` || href === `mailto:${text}`)
  );
}

/** The properties that the components show as text. */
const SHOWN_PROPERTIES = ["href", "src", "alt", "title"];

/** The text of an element that has exactly one text child, else `null`. */
function onlyText(children: unknown): string | null {
  if (!Array.isArray(children) || children.length !== 1) {
    return null;
  }
  const child: unknown = children[0];
  if (typeof child !== "object" || child === null || Reflect.get(child, "type") !== "text") {
    return null;
  }
  const value = Reflect.get(child, "value");
  return typeof value === "string" ? value : null;
}

/**
 * The texts that the timeline shows outside code for `body`: each text node
 * that is not in a `code` element, and each address, title and alternative
 * text that the components show as text. A body that shows as plain text
 * gives its whole text. The order is the order of the document.
 */
export function textOutsideCode(body: string): string[] {
  if (bodyForm(body).kind === "plain") {
    return [plainText(body)];
  }
  const texts: string[] = [];
  const capture = () => (tree: unknown) => {
    collect(tree, false, texts);
  };
  const options = pipelineOptions(body);
  // `ReactMarkdown` is a plain function with no hooks: it parses and runs
  // the plugins at once. Its result (React elements) is not used.
  ReactMarkdown({
    ...options,
    rehypePlugins: [...(options.rehypePlugins ?? []), capture],
    children: body,
  });
  return texts;
}

function collect(node: unknown, inCode: boolean, texts: string[]): void {
  if (typeof node !== "object" || node === null) {
    return;
  }
  const type = Reflect.get(node, "type");
  const value = Reflect.get(node, "value");
  if ((type === "text" || type === "raw") && typeof value === "string") {
    if (!inCode) {
      texts.push(value);
    }
    return;
  }
  const code = inCode || (type === "element" && Reflect.get(node, "tagName") === "code");
  const properties = Reflect.get(node, "properties");
  const children = Reflect.get(node, "children");
  if (type === "element" && typeof properties === "object" && properties !== null && !code) {
    const linkText = Reflect.get(node, "tagName") === "a" ? onlyText(children) : null;
    for (const name of SHOWN_PROPERTIES) {
      const shown = Reflect.get(properties, name);
      if (typeof shown === "string" && !(name === "href" && addressFromText(shown, linkText))) {
        texts.push(shown);
      }
    }
  }
  if (Array.isArray(children)) {
    for (const child of children) {
      collect(child, code, texts);
    }
  }
}
