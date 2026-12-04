import { Component, type ErrorInfo, type JSX, memo, type ReactNode } from "react";
import type { Components } from "react-markdown";
import { type PlainReason, plainText, processBody } from "./pipeline";
import "./markdown.css";

/**
 * The body of a message as Markdown (PRD 7.1, PRD 12 "Rendering").
 *
 * The body comes from an agent or from the human, and an agent can pass on a
 * hostile text. The rules:
 *
 * - The human sees each character that the agents read. Raw HTML shows as
 *   text (an HTML comment cannot hide words). A link reference definition, a
 *   footnote, an image, a table with extra cells and the info text of a code
 *   fence show as their source text. A link shows its address and title as
 *   text. A character that the hub refuses, or a long row of hidden
 *   characters, shows as `[U+XXXX]` (`hubCharacters.ts`).
 * - Only the elements in `ALLOWED` (`pipeline.ts`) are made. An element that
 *   is not in the list gives its content only.
 * - Each element gets no attribute from the Markdown: no `id`, no `class`, no
 *   `style`, no `href` and no `src`. The components below make each element
 *   with fixed attributes.
 * - A link does not navigate the window. No image is loaded.
 * - Each block has `dir="auto"`, so that a right-to-left paragraph does not
 *   change the direction of the text around it.
 * - Each stage of `pipeline.ts` has a budget. A body above one shows as plain
 *   text with a note.
 * - An error boundary keeps a render error in this body: the body then shows
 *   as plain text, and the rest of the timeline stays.
 * - `formatted: false` shows the plain text with no parse (a row out of view).
 *
 * The component is `memo`: it parses a body again only when the body changes.
 */
export const Markdown = memo(function Markdown(props: {
  body: string;
  formatted?: boolean;
}): JSX.Element {
  if (props.formatted === false) {
    return (
      <div className="md">
        <pre className="md-plain md-unformatted" dir="auto">
          {plainText(props.body)}
        </pre>
      </div>
    );
  }
  return (
    <div className="md">
      <BodyBoundary key={props.body} body={props.body}>
        <FormattedBody body={props.body} />
      </BodyBoundary>
    </div>
  );
});

/** Runs the pipeline. An error goes to the `BodyBoundary` around it. */
function FormattedBody(props: { body: string }): ReactNode {
  const result = processBody(props.body, COMPONENTS);
  return result.kind === "plain" ? (
    <PlainBody body={props.body} reason={result.reason} />
  ) : (
    result.element
  );
}

const PLAIN_NOTES: Record<PlainReason, string> = {
  size: "Formatting was not applied: the message is too long.",
  nesting: "Formatting was not applied: the message has too many nested lists or quotes.",
  markup: "Formatting was not applied: the message has too much markup.",
  depth: "Formatting was not applied: the message has too many nested parts.",
  nodes: "Formatting was not applied: the message has too many parts.",
  cells: "Formatting was not applied: the message has too many table cells.",
  text: "Formatting was not applied: the message shows too much text.",
  error: "Formatting was not applied: the message could not be formatted.",
};

/** A body as plain text, with a note that tells why. Each character shows. */
export function PlainBody(props: { body: string; reason: PlainReason }): JSX.Element {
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

/** The address and the title of a link, as text. */
function Address(props: { href: string; title: string | undefined }): JSX.Element | null {
  const parts: string[] = [];
  if (props.href.length > 0) {
    parts.push(props.href);
  }
  if (props.title !== undefined && props.title.length > 0) {
    parts.push(`"${props.title}"`);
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

/**
 * A link: the text, then the address and the title as text. Nothing
 * navigates. A link that the parser made from the text (`dataAutolink`,
 * `visible.ts`) shows its address once, as its text.
 */
function Link(
  props: Children & {
    href?: string | undefined;
    title?: string | undefined;
    node?: { properties?: Record<string, unknown> } | undefined;
  },
): JSX.Element {
  const autolink = props.node?.properties?.dataAutolink === true;
  return (
    <span className="md-link">
      {props.children}
      <Address href={autolink ? "" : (props.href ?? "")} title={props.title} />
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
