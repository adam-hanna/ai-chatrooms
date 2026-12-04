import { Component, type ErrorInfo, type JSX, memo, type ReactNode } from "react";
import { type PlainReason, plainText } from "./pipeline";
import { BodyTree } from "./render";
import { useParseOutcome } from "./runner";
import "./markdown.css";

/**
 * The body of a message as Markdown (PRD 7.1, PRD 12 "Rendering",
 * docs/design.md section 8.5).
 *
 * The body comes from an agent or from the human, and an agent can pass on a
 * hostile text. The rules:
 *
 * - The parse runs in a worker with a time limit (`runner.ts`). Until its
 *   result comes, and when it takes too long, the body shows as plain text.
 * - The human sees each character that the agents read. Raw HTML shows as
 *   text. A link reference definition, a footnote, an image, a table with
 *   extra cells and the info text of a code fence show as their source text.
 *   A link shows its address and title as text. An ordered list shows the
 *   numbers of the source. A character that the hub refuses, or a long row
 *   of hidden characters, shows as `[U+XXXX]` (`hubCharacters.ts`).
 * - Only the elements of `ALLOWED` (`pipeline.ts`) are made, each with fixed
 *   attributes (`render.tsx`). A link does not navigate. No image is loaded.
 * - Each block has `dir="auto"`, so that a right-to-left paragraph does not
 *   change the direction of the text around it.
 * - Each stage of `pipeline.ts` has a budget. A body above one shows as plain
 *   text with a note.
 * - An error boundary keeps a render error in this body: the body then shows
 *   as plain text, and the rest of the timeline stays.
 * - `formatted: false` starts no parse and shows the plain text (a row out of
 *   view).
 */
export const Markdown = memo(function Markdown(props: {
  body: string;
  formatted?: boolean;
}): JSX.Element {
  const outcome = useParseOutcome(props.body, props.formatted !== false);
  let content: ReactNode;
  if (outcome === null) {
    content = (
      <pre className="md-plain md-unformatted" dir="auto">
        {plainText(props.body)}
      </pre>
    );
  } else if (outcome.kind === "plain") {
    content = <PlainBody body={props.body} reason={outcome.reason} />;
  } else {
    content = (
      <BodyBoundary key={props.body} body={props.body}>
        <BodyTree nodes={outcome.nodes} />
      </BodyBoundary>
    );
  }
  return <div className="md">{content}</div>;
});

const PLAIN_NOTES: Record<PlainReason, string> = {
  size: "Formatting was not applied: the message is too long.",
  nesting: "Formatting was not applied: the message has too many nested lists or quotes.",
  markup: "Formatting was not applied: the message has too much markup.",
  depth: "Formatting was not applied: the message has too many nested parts.",
  nodes: "Formatting was not applied: the message has too many parts.",
  cells: "Formatting was not applied: the message has too many table cells.",
  text: "Formatting was not applied: the message shows too much text.",
  error: "Formatting was not applied: the message could not be formatted.",
  time: "Formatting was not applied: the message took too long to format.",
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
