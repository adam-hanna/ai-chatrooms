// The rule "the human sees each character that the agents read" (PRD 12
// "Rendering"). Agents read the raw body. Markdown hides some of its text:
// a link reference definition, a footnote, the info text of a code fence,
// and a character that an entity makes (`&#x202E;`). The two plugins below
// keep that text visible. Pure functions on the syntax trees. They need no
// type package: each node is checked at run time.

/** A node of an mdast or hast tree, as far as these plugins read it. */
type TreeNode = {
  type: string;
  children?: unknown;
  value?: unknown;
  lang?: unknown;
  meta?: unknown;
  position?: unknown;
  properties?: unknown;
  tagName?: unknown;
};

function isNode(value: unknown): value is TreeNode {
  return (
    typeof value === "object" && value !== null && "type" in value && typeof value.type === "string"
  );
}

function childrenOf(node: TreeNode): unknown[] | null {
  return Array.isArray(node.children) ? node.children : null;
}

/** The start and end offsets of a node in the source, or `null`. */
function offsets(node: TreeNode): { start: number; end: number } | null {
  const position = node.position;
  if (typeof position !== "object" || position === null) {
    return null;
  }
  const start = Reflect.get(position, "start");
  const end = Reflect.get(position, "end");
  const startOffset =
    typeof start === "object" && start !== null ? Reflect.get(start, "offset") : null;
  const endOffset = typeof end === "object" && end !== null ? Reflect.get(end, "offset") : null;
  return typeof startOffset === "number" && typeof endOffset === "number"
    ? { start: startOffset, end: endOffset }
    : null;
}

/**
 * A remark plugin. Each node that Markdown does not show also shows as its
 * source text: a link reference definition (`[a]: url "title"`; the
 * definition stays, so that a reference to it works), a footnote reference
 * (`[^note]`) and a footnote definition (both become text, so no footnote
 * section, no anchor and no id). A code block with an info
 * text (`ts title="x"`) gets the info text as a line of code above it.
 */
export function sourceAsText(source: string) {
  return function attach() {
    return function transform(tree: unknown): void {
      if (isNode(tree)) {
        replaceInChildren(tree, source);
      }
    };
  };
}

function replaceInChildren(parent: TreeNode, source: string): void {
  const children = childrenOf(parent);
  if (children === null) {
    return;
  }
  for (let index = 0; index < children.length; index += 1) {
    const child = children[index];
    if (!isNode(child)) {
      continue;
    }
    const range = offsets(child);
    const text = range === null ? "" : source.slice(range.start, range.end);
    if (child.type === "definition") {
      // Keep the definition, so that a reference to it still works, and show its source.
      children.splice(index + 1, 0, {
        type: "paragraph",
        children: [{ type: "text", value: text }],
      });
      index += 1;
    } else if (child.type === "footnoteDefinition") {
      children[index] = { type: "paragraph", children: [{ type: "text", value: text }] };
    } else if (child.type === "footnoteReference") {
      children[index] = { type: "text", value: text };
    } else {
      if (child.type === "code") {
        const info = [child.lang, child.meta].filter(
          (part) => typeof part === "string" && part.length > 0,
        );
        if (info.length > 0) {
          children.splice(index, 0, {
            type: "paragraph",
            children: [{ type: "inlineCode", value: info.join(" ") }],
          });
          index += 1;
        }
      }
      replaceInChildren(child, source);
    }
  }
}

/** The properties of an element that the components show as text. */
const SHOWN_PROPERTIES = ["href", "src", "alt", "title"];

/**
 * A rehype plugin. In each text, and in each property that the components
 * show as text, a character that can hide or reorder text becomes a visible
 * `[U+XXXX]`. The hub refuses these characters in a body, but an entity of
 * Markdown (`&#x202E;`) makes them after that check.
 */
export function markHidden() {
  return function transform(tree: unknown): void {
    if (isNode(tree)) {
      markNode(tree);
    }
  };
}

function markNode(node: TreeNode): void {
  if ((node.type === "text" || node.type === "raw") && typeof node.value === "string") {
    node.value = showHidden(node.value);
  }
  const properties = node.properties;
  if (typeof properties === "object" && properties !== null) {
    for (const name of SHOWN_PROPERTIES) {
      const value = Reflect.get(properties, name);
      if (typeof value === "string") {
        Reflect.set(properties, name, showHidden(value));
      }
    }
  }
  for (const child of childrenOf(node) ?? []) {
    if (isNode(child)) {
      markNode(child);
    }
  }
}

/**
 * True for a character that can hide or reorder text and that the hub
 * refuses in a body: a control character other than tab, line feed, carriage
 * return and form feed; a bidi embedding, override or isolate; the line and
 * paragraph separators; a tag character.
 */
export function isHiddenCharacter(code: number): boolean {
  return (
    (code <= 0x1f && code !== 0x09 && code !== 0x0a && code !== 0x0c && code !== 0x0d) ||
    (code >= 0x7f && code <= 0x9f) ||
    (code >= 0x202a && code <= 0x202e) ||
    (code >= 0x2066 && code <= 0x2069) ||
    code === 0x2028 ||
    code === 0x2029 ||
    (code >= 0xe0000 && code <= 0xe007f)
  );
}

/** Replaces each hidden character (`isHiddenCharacter`) with `[U+XXXX]`. */
export function showHidden(text: string): string {
  let result = "";
  let changed = false;
  for (const char of text) {
    const code = char.codePointAt(0) ?? 0;
    if (isHiddenCharacter(code)) {
      result += `[U+${code.toString(16).toUpperCase().padStart(4, "0")}]`;
      changed = true;
    } else {
      result += char;
    }
  }
  return changed ? result : text;
}
