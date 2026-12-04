// The rule "the human sees each character that the agents read" (PRD 12
// "Rendering"). Agents read the raw body. Markdown hides some of its text.
// The remark plugin below keeps that text visible. It walks the tree with a
// stack, not with recursion, so that a deep tree cannot overflow the stack.
// It needs no type package: each node is checked at run time.

/** A node of an mdast tree, as far as this plugin reads it. */
type TreeNode = {
  type: string;
  children?: unknown;
  value?: unknown;
  lang?: unknown;
  meta?: unknown;
  position?: unknown;
  align?: unknown;
  data?: unknown;
  referenceType?: unknown;
  label?: unknown;
  ordered?: unknown;
};

export function isNode(value: unknown): value is TreeNode {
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

function sourceOf(node: TreeNode, source: string): string {
  const range = offsets(node);
  return range === null ? "" : source.slice(range.start, range.end);
}

/** A paragraph that shows `text` with its line breaks. */
function linesParagraph(text: string): TreeNode {
  const children: TreeNode[] = [];
  text.split("\n").forEach((line, index) => {
    if (index > 0) {
      children.push({ type: "break" });
    }
    children.push({ type: "text", value: line });
  });
  return { type: "paragraph", children };
}

/** True when a row of the table has more cells than the table has columns. */
function hasExtraCells(table: TreeNode): boolean {
  const columns = Array.isArray(table.align) ? table.align.length : 0;
  return (childrenOf(table) ?? []).some((row) => {
    const cells = isNode(row) ? childrenOf(row) : null;
    return cells !== null && cells.length > columns;
  });
}

/**
 * A remark plugin. `source` is the text that the parser read. Each part that
 * Markdown does not show also shows as its source text:
 *
 * - A link reference definition (`[a]: url "title"`) stays, so that a
 *   reference to it works, and a paragraph with its source follows it.
 * - A footnote reference (`[^note]`) and a footnote definition become their
 *   source text: no footnote section, no anchor and no id.
 * - An image becomes its source text (`![label](src "title")`). Its label can
 *   hold a link, a title or another image, and the alternative text of
 *   Markdown keeps only the plain text of the label.
 * - A table with a row that has more cells than the table has columns
 *   becomes its source lines. Markdown drops the extra cells.
 * - A full reference link (`[text][label]`) shows its label after it.
 * - Each item of an ordered list gets the property `dataNumber`: its number
 *   as the source writes it (`987654321.`, `9)`). Markdown numbers the items
 *   again from the first one, and agents read the source numbers.
 * - A code block with an info text (`ts title="x"`) gets the info text as a
 *   line of code above it.
 * - A link that the parser made from the text (`<https://x>`, `www.x`, an
 *   e-mail address) gets the property `dataAutolink`, so that its address
 *   shows once.
 */
export function sourceAsText(source: string) {
  return function attach() {
    return function transform(tree: unknown): void {
      if (!isNode(tree)) {
        return;
      }
      const stack: TreeNode[] = [tree];
      for (let parent = stack.pop(); parent !== undefined; parent = stack.pop()) {
        const children = childrenOf(parent);
        if (children === null) {
          continue;
        }
        for (let index = 0; index < children.length; index += 1) {
          const child = children[index];
          if (!isNode(child)) {
            continue;
          }
          const replaced = replacement(child, source);
          if (replaced !== null) {
            children.splice(index, 1, ...replaced);
            index += replaced.length - 1;
            continue;
          }
          if (child.type === "link" && !sourceOf(child, source).startsWith("[")) {
            child.data = { hProperties: { dataAutolink: true } };
          }
          if (child.type === "list" && child.ordered === true) {
            numberItems(child, source);
          }
          stack.push(child);
          if (
            child.type === "linkReference" &&
            child.referenceType === "full" &&
            typeof child.label === "string"
          ) {
            children.splice(index + 1, 0, { type: "text", value: `[${child.label}]` });
            index += 1;
          }
        }
      }
    };
  };
}

/** Gives each item of an ordered list its number as the source writes it. */
function numberItems(list: TreeNode, source: string): void {
  for (const item of childrenOf(list) ?? []) {
    if (!isNode(item)) {
      continue;
    }
    const range = offsets(item);
    const marker =
      range === null ? null : /^[0-9]{1,9}[.)]/.exec(source.slice(range.start, range.start + 10));
    if (marker !== null) {
      item.data = { hProperties: { dataNumber: marker[0] } };
    }
  }
}

/** The nodes that take the place of `node`, or `null` to keep it and walk into it. */
function replacement(node: TreeNode, source: string): TreeNode[] | null {
  const text = sourceOf(node, source);
  switch (node.type) {
    case "definition":
      return [node, linesParagraph(text)];
    case "footnoteDefinition":
      return [linesParagraph(text)];
    case "footnoteReference":
    case "image":
    case "imageReference":
      return [{ type: "text", value: text }];
    case "table":
      return hasExtraCells(node) ? [linesParagraph(text)] : null;

    case "code": {
      const info = [node.lang, node.meta].filter(
        (part) => typeof part === "string" && part.length > 0,
      );
      if (info.length === 0) {
        return null;
      }
      return [
        { type: "paragraph", children: [{ type: "inlineCode", value: info.join(" ") }] },
        node,
      ];
    }
    default:
      return null;
  }
}
