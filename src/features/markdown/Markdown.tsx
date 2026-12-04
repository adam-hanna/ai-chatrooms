import { Component, type ErrorInfo, type JSX, memo, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import type { PlainReason } from "./limits";
import { addressFromText, bodyForm, pipelineOptions, plainText } from "./pipeline";
import "./markdown.css";

/**
 * The body of a message as Markdown (PRD 7.1, PRD 12 "Rendering").
 *
 * The body comes from an agent or from the human, and an agent can pass on a
 * hostile text. The rules:
 *
 * - The human sees each character that the agents read. Raw HTML shows as
 *   text (an HTML comment cannot hide words). A link reference definition, a
 *   footnote and the info text of a code fence show as their source text. A
 *   link and an image show their address and title as text. A character
 *   that an entity makes and that can hide or reorder text shows as
 *   `[U+XXXX]` (`visible.ts`).
 * - Only the elements in `ALLOWED` (`pipeline.ts`) are made. An element that
 *   is not in the list gives its content only.
 * - Each element gets no attribute from the Markdown: no `id`, no `class`, no
 *   `style`, no `href` and no `src`. The components below make each element
 *   with fixed attributes.
 * - A link does not navigate the window. An image is not loaded.
 * - Each block has `dir="auto"`, so that a right-to-left paragraph does not
 *   change the direction of the text around it.
 * - A body above the limits of `limits.ts` (deep nesting, much markup, too
 *   long) shows as plain text with a note. The parser is then not used.
 * - An error boundary keeps a render error in this body: the body then shows
 *   as plain text, and the rest of the timeline stays.
 *
 * The component is `memo`: it parses a body again only when the body changes.
 */
export const Markdown = memo(function Markdown(props: { body: string }): JSX.Element {
  const form = bodyForm(props.body);
  return (
    <div className="md">
      {form.kind === "plain" ? (
        <PlainBody body={props.body} reason={form.reason} />
      ) : (
        <BodyBoundary key={props.body} body={props.body}>
          <ReactMarkdown {...pipelineOptions(props.body)} components={COMPONENTS}>
            {props.body}
          </ReactMarkdown>
        </BodyBoundary>
      )}
    </div>
  );
});

const PLAIN_NOTES: Record<PlainReason | "error", string> = {
  size: "Formatting was not applied: the message is too long.",
  nesting: "Formatting was not applied: the message has too many nested lists or quotes.",
  markup: "Formatting was not applied: the message has too much markup.",
  error: "Formatting was not applied: the message could not be formatted.",
};

/** A body as plain text, with a note that tells why. Each character shows. */
export function PlainBody(props: { body: string; reason: PlainReason | "error" }): JSX.Element {
  return (
    <>
      <p className="md-note">{PLAIN_NOTES[props.reason]}</p>
      <pre className="md-plain" dir="auto">
        {plainText(props.body)}
      </pre>
    </>
  );
}

/**
 * Keeps a render error of one body in that body. The fallback is the plain
 * text of the body. The `key` of the boundary is the body, so a new body
 * gets a new try.
 */
export class BodyBoundary extends Component<
  { body: string; children: ReactNode },
  { failed: boolean }
> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(_error: unknown, _info: ErrorInfo): void {
    // The fallback shows the body. The message text is not logged (AGENTS.md:
    // message bodies are logged only at debug level).
  }

  override render(): ReactNode {
    return this.state.failed ? (
      <PlainBody body={this.props.body} reason="error" />
    ) : (
      this.props.children
    );
  }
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
/**
 * A table scrolls to the side in its own box, so that no cell is out of
 * view. The box takes the keyboard focus, so that the keyboard can scroll it.
 */
function Table(props: Children): JSX.Element {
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

/**
 * The address and the title of a link or an image, as text. The address of
 * a link that the parser made from the text itself (`https://x`, `www.x`,
 * `a@b.example`) is not shown again.
 */
function Address(props: {
  href: string;
  title: string | undefined;
  text: ReactNode;
}): JSX.Element | null {
  const { href, text } = props;
  const title = props.title ?? "";
  const fromText = addressFromText(href, text);
  const parts: string[] = [];
  if (href.length > 0 && !fromText) {
    parts.push(href);
  }
  if (title.length > 0) {
    parts.push(`"${title}"`);
  }
  if (parts.length === 0) {
    return null;
  }
  return (
    <>
      {" "}
      <bdi className="md-address" dir="ltr">
        ({parts.join(" ")})
      </bdi>
    </>
  );
}

/** A link: the text, then the address and the title as text. Nothing navigates. */
function Link(
  props: Children & { href?: string | undefined; title?: string | undefined },
): JSX.Element {
  return (
    <span className="md-link">
      {props.children}
      <Address href={props.href ?? ""} title={props.title} text={props.children} />
    </span>
  );
}

/** An image is not loaded: its alternative text, its address and its title as text. */
function Image(props: {
  alt?: string | undefined;
  src?: string | Blob | undefined;
  title?: string | undefined;
}): JSX.Element {
  const alt = props.alt !== undefined && props.alt.length > 0 ? props.alt : "no description";
  const src = typeof props.src === "string" ? props.src : "";
  return (
    <span className="md-image">
      <bdi>[Image: {alt}]</bdi>
      <Address href={src} title={props.title} text={null} />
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
