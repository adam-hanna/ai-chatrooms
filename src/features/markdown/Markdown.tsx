import { type JSX, memo, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import "./markdown.css";

/**
 * The body of a message as Markdown (PRD 7.1, PRD 12 "Rendering").
 *
 * The body comes from an agent or from the human, and an agent can pass on a
 * hostile text. The rules:
 *
 * - Raw HTML does not become an element. It shows as text, so that the human
 *   sees the same text as the agents (an HTML comment cannot hide words from
 *   the human).
 * - Only the elements in `ALLOWED` are made. An element that is not in the
 *   list gives its content only.
 * - Each element gets no attribute from the Markdown: no `id`, no `class`, no
 *   `style`, no `href` and no `src`. The components below make each element
 *   with fixed attributes.
 * - A link does not navigate the window. It shows its text and its address as
 *   text. An image is not loaded. It shows its alternative text and its
 *   address as text.
 * - Each block has `dir="auto"`, so that a right-to-left paragraph does not
 *   change the direction of the text around it.
 *
 * The component is `memo`: it parses a body again only when the body changes.
 */
export const Markdown = memo(function Markdown(props: { body: string }): JSX.Element {
  return (
    <div className="md">
      <ReactMarkdown
        remarkPlugins={REMARK_PLUGINS}
        allowedElements={ALLOWED}
        unwrapDisallowed={true}
        skipHtml={false}
        urlTransform={keepAddress}
        components={COMPONENTS}
      >
        {props.body}
      </ReactMarkdown>
    </div>
  );
});

const REMARK_PLUGINS = [remarkGfm];

/** The elements that the Markdown can make. Each has a component below. */
const ALLOWED: readonly string[] = [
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

type Children = { children?: ReactNode };

// Each element below has no attribute from the Markdown, only its content.
// Block elements get `dir="auto"`.

function Br(): JSX.Element {
  return <br />;
}
function Code(props: Children): JSX.Element {
  return <code>{props.children}</code>;
}
function Del(props: Children): JSX.Element {
  return <del>{props.children}</del>;
}
function Em(props: Children): JSX.Element {
  return <em>{props.children}</em>;
}
function Hr(): JSX.Element {
  return <hr />;
}
function Strong(props: Children): JSX.Element {
  return <strong>{props.children}</strong>;
}
function Tbody(props: Children): JSX.Element {
  return <tbody>{props.children}</tbody>;
}
function Thead(props: Children): JSX.Element {
  return <thead>{props.children}</thead>;
}
function Tr(props: Children): JSX.Element {
  return <tr>{props.children}</tr>;
}
function Blockquote(props: Children): JSX.Element {
  return <blockquote dir="auto">{props.children}</blockquote>;
}
function Li(props: Children): JSX.Element {
  return <li dir="auto">{props.children}</li>;
}
function P(props: Children): JSX.Element {
  return <p dir="auto">{props.children}</p>;
}
function Pre(props: Children): JSX.Element {
  return <pre dir="auto">{props.children}</pre>;
}
function Table(props: Children): JSX.Element {
  return <table dir="auto">{props.children}</table>;
}
function Ul(props: Children): JSX.Element {
  return <ul dir="auto">{props.children}</ul>;
}

/**
 * A heading of the body is a bold paragraph. An `h1` in a message must not
 * look like a part of the app, and the headings of the page stay the headings
 * of the app.
 */
function Heading(props: Children): JSX.Element {
  return (
    <p className="md-heading" dir="auto">
      {props.children}
    </p>
  );
}

function OrderedList(props: Children & { start?: number | undefined }): JSX.Element {
  const start =
    typeof props.start === "number" && Number.isSafeInteger(props.start) ? props.start : 1;
  return (
    <ol dir="auto" start={start}>
      {props.children}
    </ol>
  );
}

/** A link: the text, then the address as text. Nothing navigates. */
function Link(props: Children & { href?: string | undefined }): JSX.Element {
  const href = props.href ?? "";
  const sameText = typeof props.children === "string" && props.children === href;
  return (
    <span className="md-link">
      {props.children}
      {href.length > 0 && !sameText && (
        <>
          {" "}
          <bdi className="md-address" dir="ltr">
            ({href})
          </bdi>
        </>
      )}
    </span>
  );
}

/** An image is not loaded: its alternative text and its address as text. */
function Image(props: { alt?: string | undefined; src?: string | Blob | undefined }): JSX.Element {
  const alt = props.alt !== undefined && props.alt.length > 0 ? props.alt : "no description";
  const src = typeof props.src === "string" ? props.src : "";
  return (
    <span className="md-image">
      <bdi>[Image: {alt}]</bdi>
      {src.length > 0 && (
        <>
          {" "}
          <bdi className="md-address" dir="ltr">
            ({src})
          </bdi>
        </>
      )}
    </span>
  );
}

/** The box of a task list item. The human cannot change it. */
function TaskBox(props: { checked?: boolean | undefined }): JSX.Element {
  const checked = props.checked === true;
  return (
    <input
      type="checkbox"
      checked={checked}
      disabled
      readOnly
      aria-label={checked ? "Done" : "Not done"}
    />
  );
}

const ALIGN_CLASSES: Record<string, string> = {
  left: "md-align-left",
  center: "md-align-center",
  right: "md-align-right",
};

type CellProps = Children & { style?: { textAlign?: unknown } | undefined };

/** The class of the alignment of a table cell. The alignment is never a `style`. */
function alignClass(props: CellProps): string | undefined {
  const align = props.style?.textAlign;
  return typeof align === "string" ? ALIGN_CLASSES[align] : undefined;
}
function Td(props: CellProps): JSX.Element {
  return (
    <td dir="auto" className={alignClass(props)}>
      {props.children}
    </td>
  );
}
function Th(props: CellProps): JSX.Element {
  return (
    <th dir="auto" className={alignClass(props)}>
      {props.children}
    </th>
  );
}

const COMPONENTS: Components = {
  a: Link,
  blockquote: Blockquote,
  br: Br,
  code: Code,
  del: Del,
  em: Em,
  h1: Heading,
  h2: Heading,
  h3: Heading,
  h4: Heading,
  h5: Heading,
  h6: Heading,
  hr: Hr,
  img: Image,
  input: TaskBox,
  li: Li,
  ol: OrderedList,
  p: P,
  pre: Pre,
  strong: Strong,
  table: Table,
  tbody: Tbody,
  td: Td,
  th: Th,
  thead: Thead,
  tr: Tr,
  ul: Ul,
};
