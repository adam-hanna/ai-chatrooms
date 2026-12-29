// Renders a parsed body (`BodyNode`, `pipeline.ts`) as React elements. Each
// element has fixed attributes: no `id`, `class`, `style`, `href` or `src`
// comes from a body. A link and an image never navigate or load. The depth
// of the tree is at most `RENDER_BUDGET.maxDepth`, so the recursion is
// bounded.

import type { JSX, ReactNode } from "react";
import type { BodyNode, BodyProps } from "./pipeline";

/** The nodes of a parsed body. */
export function BodyTree(props: { nodes: readonly BodyNode[] }): JSX.Element {
  return <>{renderNodes(props.nodes)}</>;
}

function renderNodes(nodes: readonly BodyNode[]): ReactNode[] {
  return nodes.map((node, index) =>
    node.kind === "text" ? (
      node.value
    ) : (
      // The list is fixed for one body: the place is a stable key.
      // biome-ignore lint/suspicious/noArrayIndexKey: the nodes of one parse never move.
      <Element key={index} node={node} />
    ),
  );
}

const ALIGN_CLASSES: Record<string, string> = {
  left: "md-align-left",
  center: "md-align-center",
  right: "md-align-right",
};

function Element(props: { node: Extract<BodyNode, { kind: "element" }> }): JSX.Element {
  const { tag, props: data } = props.node;
  const children = renderNodes(props.node.children);
  switch (tag) {
    case "a":
      return <Link data={data}>{children}</Link>;
    case "blockquote":
      return <blockquote dir="auto">{children}</blockquote>;
    case "br":
      return <br />;
    case "code":
      return <code>{children}</code>;
    case "del":
      return <del>{children}</del>;
    case "em":
      return <em>{children}</em>;
    case "h1":
    case "h2":
    case "h3":
    case "h4":
    case "h5":
    case "h6":
      // A heading of a body is a bold paragraph: it must not look like a part
      // of the app, and the headings of the page stay those of the app.
      return (
        <p className="md-heading" dir="auto">
          {children}
        </p>
      );
    case "hr":
      return <hr />;
    case "input":
      return (
        <input
          type="checkbox"
          checked={data.checked === true}
          disabled
          readOnly
          aria-label={data.checked === true ? "Done" : "Not done"}
        />
      );
    case "li":
      return data.number === undefined ? (
        <li dir="auto">{children}</li>
      ) : (
        // The number as the source writes it, as text (`list-style: none`).
        <li dir="auto" className="md-numbered">
          <span className="md-number">{data.number}</span>
          <div className="md-item">{children}</div>
        </li>
      );
    case "ol":
      return (
        <ol dir="auto" className="md-ordered">
          {children}
        </ol>
      );
    case "p":
      return <p dir="auto">{children}</p>;
    case "pre":
      return <pre dir="auto">{children}</pre>;
    case "strong":
      return <strong>{children}</strong>;
    case "table":
      return <Table>{children}</Table>;
    case "tbody":
      return <tbody>{children}</tbody>;
    case "thead":
      return <thead>{children}</thead>;
    case "tr":
      return <tr>{children}</tr>;
    case "td":
      return (
        <td dir="auto" className={alignClass(data)}>
          {children}
        </td>
      );
    case "th":
      return (
        <th dir="auto" className={alignClass(data)}>
          {children}
        </th>
      );
    case "ul":
      return <ul dir="auto">{children}</ul>;
    default:
      // `pipeline.ts` lets no other element through. Show its content only.
      return <>{children}</>;
  }
}

function alignClass(data: BodyProps): string | undefined {
  return data.align === undefined ? undefined : ALIGN_CLASSES[data.align];
}

/**
 * A table scrolls to the side in its own box, so that no cell is out of
 * view. The box takes the keyboard focus, so that the keyboard can scroll it.
 */
function Table(props: { children: ReactNode }): JSX.Element {
  return (
    <section
      className="md-table"
      aria-label="Table"
      // biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus (WCAG 2.1.1).
      tabIndex={0}
    >
      <table dir="auto">{props.children}</table>
    </section>
  );
}

/**
 * A link: the text, then the address and the title as text. Nothing
 * navigates. A link that the parser made from the text (`autolink`) shows its
 * address once, as its text.
 */
function Link(props: { data: BodyProps; children: ReactNode }): JSX.Element {
  const parts: string[] = [];
  if (props.data.href !== undefined && props.data.href.length > 0 && props.data.autolink !== true) {
    parts.push(props.data.href);
  }
  if (props.data.title !== undefined && props.data.title.length > 0) {
    parts.push(`"${props.data.title}"`);
  }
  return (
    <span className="md-link">
      {props.children}
      {parts.length > 0 && (
        <>
          {" "}
          <bdi className="md-address" dir="ltr">
            ({parts.join(" ")})
          </bdi>
        </>
      )}
    </span>
  );
}
