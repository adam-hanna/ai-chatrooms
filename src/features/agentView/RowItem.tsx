// The row components of the history of an agent (PRD 11.5;
// docs/design-agent-view.md, section 4.3).
//
// The look is the look of the chat: a text of the agent is a card with the
// name of the agent and the same Markdown as a message. A tool call, a
// result, a plan and each other row is a block between the cards.
//
// Each text shows in full, with no click (owner decision of 28 December 2026,
// #489). A very long block has a "Collapse" button. Each text comes from the
// core, an agent or a tool. It shows as text only (never as markup of the
// app), with each hidden character as `[U+XXXX]` (`visibleText`). The view
// does not use `boxText` of the approvals tray: that function replaces a long
// indent or some empty lines by a marker, and a file or a command output would
// lose its form.
//
// The thinking summary (#490) is not Markdown. Markdown joins the lines of a
// paragraph and drops the spaces at the start of a line, and it parses only a
// finished text, so the live text would change its form when its row comes.
// The view shows the text as it is, and only a line `**Title**` as a title.

import {
  createContext,
  type JSX,
  memo,
  type ReactNode,
  useCallback,
  useContext,
  useId,
  useMemo,
  useState,
  useSyncExternalStore,
} from "react";
import { platform } from "../../core/platform";
import { visibleText } from "../approvals/inputView";
import { Markdown } from "../markdown/Markdown";
import {
  type Field,
  type Missing,
  missingText,
  type PlanMark,
  type Rest,
  type Row,
  type StoredText,
  sameRow,
  type ToolResult,
  thinkingPieces,
} from "./turnRows";
import { rowIdText, type WholeResult, type WholeRows } from "./wholeRows";

/** A block with more lines or more characters has a "Collapse" button. */
export const LONG_LINES = 40;
export const LONG_CHARS = 4000;

/** The most characters of a field value that shows on the line of its name. */
const SHORT_VALUE = 100;

/**
 * The history gets the element of a block just before the block opens or
 * closes, so that it can keep the place of the reader.
 */
export const BlockToggle = createContext<(element: HTMLElement) => void>(() => undefined);

/** The whole results of the history (#490). */
export const WholeResults = createContext<WholeRows | null>(null);

export function resultLabel(result: ToolResult): string {
  return result.ok === null ? "Result" : result.ok ? "Succeeded" : "Failed";
}

/** The count of lines of a text. A last line break does not start a line. */
function linesOf(text: string): number {
  let lines = 1;
  for (
    let at = text.indexOf("\n");
    at >= 0 && at < text.length - 1;
    at = text.indexOf("\n", at + 1)
  )
    lines += 1;
  return lines;
}

function sizeText(text: string): string {
  const lines = linesOf(text);
  return lines > 1
    ? `${lines.toLocaleString("en-US")} lines`
    : `${text.length.toLocaleString("en-US")} characters`;
}

/** A name from the core, an agent or a tool. */
function Name(props: { children: string }): JSX.Element {
  return <bdi className="agent-untrusted">{visibleText(props.children)}</bdi>;
}

/** The words about the part of a text that is not in the store. */
function MissingNote(props: { missing: Missing | null }): JSX.Element | null {
  return props.missing === null ? null : (
    <p className="agent-missing">{missingText(props.missing)}</p>
  );
}

/** A text in monospace, in full. */
function Plain(props: { text: string }): JSX.Element {
  const shown = useMemo(() => visibleText(props.text), [props.text]);
  return (
    <pre className="agent-box agent-untrusted" dir="auto">
      {shown}
    </pre>
  );
}

/**
 * A text in monospace with a label. A long text has a "Collapse" button on
 * the line of the label. That line stays in view while the text scrolls.
 */
export function TextBlock(props: {
  label: ReactNode;
  name: string;
  value: StoredText;
  /** The element that shows the text: `Plain` when absent. */
  body?: (props: { text: string }) => JSX.Element;
}): JSX.Element {
  const { text, missing } = props.value;
  const Body = props.body ?? Plain;
  const id = useId();
  const toggle = useContext(BlockToggle);
  const [open, setOpen] = useState(true);
  const long = text.length > LONG_CHARS || linesOf(text) > LONG_LINES;
  return (
    <div className="agent-text-block">
      <p className={`agent-block-label${long ? " agent-block-label-long" : ""}`}>
        <span>{props.label}</span>
        {long && (
          <button
            type="button"
            className="agent-collapse"
            aria-expanded={open}
            aria-controls={open ? id : undefined}
            aria-label={`${open ? "Collapse" : "Expand"} ${props.name}`}
            onClick={(event) => {
              toggle(event.currentTarget);
              setOpen(!open);
            }}
          >
            {open ? "Collapse" : `Expand (${sizeText(text)})`}
          </button>
        )}
      </p>
      {open && (
        <div id={id}>
          {text.length > 0 ? (
            <Body text={text} />
          ) : (
            missing === null && <p className="muted agent-empty">Empty.</p>
          )}
        </div>
      )}
      <MissingNote missing={missing} />
    </div>
  );
}

/**
 * Tells if a value shows on the line of its name. A value that starts or ends
 * with white space, or that is only white space, shows in its own box: there
 * the reader sees the indent.
 */
function isShort(value: StoredText): boolean {
  return (
    value.missing === null &&
    value.text.length > 0 &&
    value.text.length <= SHORT_VALUE &&
    !/[\r\n]|^\s|\s$/.test(value.text)
  );
}

/** One field of the input of a tool call. */
function FieldItem(props: { field: Field }): JSX.Element {
  const { name, value } = props.field;
  if (name !== null && isShort(value)) {
    return (
      <p className="agent-field-short">
        <span className="agent-field-name">
          <Name>{name}</Name>:
        </span>{" "}
        <bdi className="agent-field-value agent-untrusted">{visibleText(value.text)}</bdi>
      </p>
    );
  }
  return (
    <TextBlock
      label={
        name === null ? (
          "Input"
        ) : (
          <span className="agent-field-name">
            <Name>{name}</Name>:
          </span>
        )
      }
      name={name === null ? "the input" : visibleText(name)}
      value={value}
    />
  );
}

/**
 * The size of a whole result for the button "Show all" of the phone, for
 * example "180 KB" (docs/design-phone.md, section 6.5). 1 KB is 1024 bytes.
 */
export function wholeSizeText(bytes: number): string {
  if (bytes < 1024) return `${bytes} bytes`;
  return `${Math.round(bytes / 1024).toLocaleString("en-US")} KB`;
}

/** The bytes of a text in UTF-8. */
function utf8Bytes(text: string): number {
  return new TextEncoder().encode(text).length;
}

/**
 * The words about the part of a result that the view reads by itself. The
 * phone form reads it only at a tap: "Show all (180 KB)" with the size of the
 * whole result (docs/design-phone.md, section 6.5).
 */
function RestNote(props: {
  rest: Rest;
  whole: WholeResult | undefined;
  onRetry: () => void;
  /** The phone form: the bytes of the whole result, and the read at a tap. */
  phone: { wholeBytes: number; onShow: () => void } | null;
}): JSX.Element {
  const { whole, phone } = props;
  const size = `${props.rest.bytes.toLocaleString("en-US")} bytes`;
  if (phone !== null && whole === undefined) {
    return (
      <p className="agent-rest muted">
        This result has {size} more.{" "}
        <button type="button" className="agent-show-all" onClick={phone.onShow}>
          Show all ({wholeSizeText(phone.wholeBytes)})
        </button>
      </p>
    );
  }
  if (whole?.state !== "failed") {
    return <p className="agent-rest muted">Loading the rest of this result: {size}.</p>;
  }
  return (
    <p className="agent-rest agent-rest-failed">
      The rest of this result ({size}) could not be read:{" "}
      <span className="agent-untrusted" dir="auto">
        {whole.error}
      </span>{" "}
      <button
        type="button"
        onClick={(event) => {
          // The button goes away: the focus stays in the history.
          event.currentTarget
            .closest<HTMLElement>(".agent-history-scroll")
            ?.focus({ preventScroll: true });
          props.onRetry();
        }}
      >
        Try again
      </button>
    </p>
  );
}

const NO_UNSUBSCRIBE = () => undefined;

/**
 * The output of a tool. A page of the core has only the first part of a long
 * output (`rest`). The history then reads the whole one when this block is near
 * the visible area: it finds the block by `data-rest`.
 */
function ResultBlock(props: { result: ToolResult; turnId: string }): JSX.Element {
  const { turnId } = props;
  const { rest } = props.result;
  const idx = rest?.idx ?? null;
  const rows = useContext(WholeResults);
  const subscribe = useCallback(
    (listener: () => void) =>
      rows === null || idx === null ? NO_UNSUBSCRIBE : rows.subscribe({ turnId, idx }, listener),
    [rows, turnId, idx],
  );
  const whole = useSyncExternalStore(subscribe, () =>
    rows === null || idx === null ? undefined : rows.get({ turnId, idx }),
  );
  const result = whole?.state === "ready" ? whole.result : props.result;
  const failed = result.ok === false;
  const waits = rest !== null && whole?.state !== "ready";
  return (
    <div
      className={`agent-result${failed ? " agent-result-failed" : ""}`}
      data-rest={waits ? rowIdText({ turnId, idx: rest.idx }) : undefined}
    >
      {result.output.text.length === 0 && result.output.missing === null ? (
        <p className="agent-block-label">
          {resultLabel(result)}
          <span className="muted"> · no output</span>
        </p>
      ) : (
        <TextBlock label={resultLabel(result)} name="the result" value={result.output} />
      )}
      {waits && (
        <RestNote
          rest={rest}
          whole={whole}
          onRetry={() => rows?.retry({ turnId, idx: rest.idx })}
          phone={
            platform.form === "phone"
              ? {
                  wholeBytes: utf8Bytes(props.result.output.text) + rest.bytes,
                  onShow: () => rows?.request({ turnId, idx: rest.idx }),
                }
              : null
          }
        />
      )}
    </div>
  );
}

/** A thinking summary: the text as it is, with each title in bold. */
export function ThinkingText(props: { text: string; live?: boolean }): JSX.Element {
  const { text, live } = props;
  const pieces = useMemo(() => thinkingPieces(text, live), [text, live]);
  return (
    <p className="agent-thinking-text agent-untrusted" dir="auto">
      {pieces.map((piece, index) => {
        const shown = visibleText(piece.text);
        // biome-ignore lint/suspicious/noArrayIndexKey: the pieces of one text
        return piece.title ? <strong key={index}>{shown}</strong> : shown;
      })}
    </p>
  );
}

/** A text of an agent or a subagent, as Markdown, as the chat shows a message. */
function MessageCard(props: {
  header: ReactNode;
  value: StoredText;
  subagent?: boolean;
}): JSX.Element {
  return (
    <div className={`agent-message${props.subagent === true ? " agent-message-subagent" : ""}`}>
      <p className="agent-message-header">{props.header}</p>
      <div className="agent-message-body">
        <Markdown body={props.value.text} />
      </div>
      <MissingNote missing={props.value.missing} />
    </div>
  );
}

type RowProps = { row: Row; turnId: string; name: string };

/**
 * One row of the turn `turnId`. `name` is the name of the agent. A row renders
 * again only when its stored rows change, or when its whole result comes.
 */
export const RowItem = memo(
  function RowItem(props: RowProps): JSX.Element {
    return <RowBody {...props} />;
  },
  (a, b) => a.name === b.name && a.turnId === b.turnId && sameRow(a.row, b.row),
);

function RowBody(props: RowProps): JSX.Element {
  const { row, turnId } = props;
  switch (row.kind) {
    case "text":
      return (
        <MessageCard
          header={
            <bdi className="agent-message-sender agent-untrusted">{visibleText(props.name)}</bdi>
          }
          value={row.text}
        />
      );
    case "thinking":
      return (
        <div className="agent-block agent-thinking">
          <TextBlock
            label={<span className="agent-row-label">Thinking (summary)</span>}
            name="the thinking summary"
            value={row.text}
            body={ThinkingText}
          />
        </div>
      );
    case "tool":
      return (
        <div className={`agent-block${row.bus ? " agent-block-bus" : ""}`}>
          <p className="agent-block-title">
            <span className="agent-row-label">{row.bus ? "Room tool" : "Tool"}</span>{" "}
            <span className="agent-tool-name">
              <Name>{row.name}</Name>
            </span>
          </p>
          {row.input.map((field, index) => (
            // The fields of one call never move: the index is a stable key.
            // biome-ignore lint/suspicious/noArrayIndexKey: a fixed list of one row
            <FieldItem key={index} field={field} />
          ))}
          {row.subagent.map((item) => (
            <MessageCard key={item.idx} header="Subagent" value={item.text} subagent />
          ))}
          {row.result !== null && <ResultBlock result={row.result} turnId={turnId} />}
        </div>
      );
    case "result":
      return (
        <div className="agent-block">
          <p className="agent-block-title">
            <span className="agent-row-label">Tool result</span>
          </p>
          <ResultBlock result={row.result} turnId={turnId} />
        </div>
      );
    case "permission":
      return (
        <p className="agent-line">
          <span className="agent-row-label">Permission</span>{" "}
          <span className="agent-tool-name">
            <Name>{row.tool}</Name>
          </span>
          : <span className="agent-untrusted">{visibleText(row.text)}</span>
        </p>
      );
    case "steered":
      return (
        <div className="agent-block agent-block-steered">
          <TextBlock
            label={<span className="agent-row-label">Urgent message</span>}
            name="the urgent message"
            value={row.text}
          />
        </div>
      );
    case "error":
      return (
        <div className="agent-block agent-block-error">
          <TextBlock
            label={<span className="agent-row-label">Error</span>}
            name="the error"
            value={row.text}
          />
        </div>
      );
    case "plan":
      return <PlanBlock row={row} />;
    case "subagent":
      return (
        <MessageCard
          header={
            <>
              Subagent of tool call <Name>{row.parent}</Name>
            </>
          }
          value={row.text}
          subagent
        />
      );
    case "other":
      return (
        <div className="agent-block">
          <TextBlock
            label={
              <span className="agent-row-label">
                Row <Name>{row.label}</Name>
              </span>
            }
            name="the row"
            value={row.text}
          />
        </div>
      );
    default:
      return unknownRow(row);
  }
}

function unknownRow(_row: never): JSX.Element {
  return <p className="agent-line muted">An unknown row.</p>;
}

/** The mark and the words of each status of a step of a plan. */
const PLAN_MARKS: Record<PlanMark, { mark: string; words: string }> = {
  completed: { mark: "✓", words: "completed" },
  in_progress: { mark: "◐", words: "in progress" },
  pending: { mark: "○", words: "pending" },
  other: { mark: "?", words: "unknown status" },
};

/** The most steps of a plan that a driver keeps (`MAX_PLAN_STEPS` of the drivers). */
export const STORED_PLAN_STEPS = 50;

/** A plan: its explanation, then its steps as a list with the status of each. */
function PlanBlock(props: { row: Extract<Row, { kind: "plan" }> }): JSX.Element {
  const { row } = props;
  return (
    <div className="agent-block agent-block-plan">
      <p className="agent-block-title">
        <span className="agent-row-label">Plan</span>
      </p>
      {row.explanation !== null && (
        <>
          <p className="agent-plan-text agent-untrusted" dir="auto">
            {visibleText(row.explanation.text)}
          </p>
          <MissingNote missing={row.explanation.missing} />
        </>
      )}
      {row.steps.length === 0 ? (
        <p className="muted agent-empty">No steps.</p>
      ) : (
        // biome-ignore lint/a11y/noRedundantRoles: VoiceOver does not read a ul with list-style none as a list.
        <ul className="agent-plan-steps" role="list">
          {row.steps.map((step, index) => {
            const { mark, words } = PLAN_MARKS[step.status];
            return (
              // The steps of one plan never move: the index is a stable key.
              // biome-ignore lint/suspicious/noArrayIndexKey: a fixed list of one row
              <li key={index} className={`agent-plan-step agent-plan-${step.status}`}>
                <span className="agent-plan-mark" aria-hidden="true">
                  {mark}
                </span>
                <div>
                  <span className="agent-plan-words">{words}: </span>
                  <bdi className="agent-untrusted">{visibleText(step.step.text)}</bdi>
                  <MissingNote missing={step.step.missing} />
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {row.steps.length >= STORED_PLAN_STEPS && (
        <p className="agent-missing">
          The app stores at most {STORED_PLAN_STEPS} steps of a plan. More steps can be missing.
        </p>
      )}
    </div>
  );
}
