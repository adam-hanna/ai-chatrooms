// The row components of a transcript (PRD 11.5; docs/design-m3.md, section
// 13.4; docs/design-agent-view.md, sections 2, A2, and 4.3). The transcript
// drawer and the agent window use them.
//
// Each text comes from the core, an agent or a tool. It shows as text only
// (never as markup), cut to its limit, with each hidden character as
// `[U+XXXX]` (`boxText`).
//
// Two looks:
//
// - "drawer": each row in a block with a label (the drawer of the room).
// - "terminal": the look of the agent window, as close to the terminal of
//   a CLI as the stored rows permit. A tool call is one line
//   `● <name>(<summary>)` with its input folded under it, and its result
//   shows its first lines under the call (`⎿`). The permission, steered,
//   error and unknown rows keep the texts of the drawer.
//
// #459, issue 5: in both looks, the newest plan of a turn shows as a list
// with a mark for each status, and each earlier plan is folded. The text of
// a subagent is folded under its tool call ("Subagent text").

import { type JSX, type ReactNode, useId, useState } from "react";
import { boxText } from "../approvals/inputView";
import {
  type Clip,
  headLines,
  type PlanMark,
  RESULT_HEAD_LINES,
  type Row,
  type SubagentClip,
  type ToolResult,
} from "./transcriptView";

/** The look of a row. */
export type RowLook = "drawer" | "terminal";

export function resultLabel(result: ToolResult): string {
  return result.ok === null ? "result" : result.ok ? "succeeded" : "failed";
}

/** The size of a folded text. */
export function sizeText(length: number): string {
  return length === 1 ? "1 character" : `${length.toLocaleString("en-US")} characters`;
}

/**
 * A folded part: a button with `aria-expanded`. The content has no elements
 * until it opens, so a long turn does not fill the DOM.
 */
export function Fold(props: { label: string; detail: string; children: ReactNode }): JSX.Element {
  const id = useId();
  const [open, setOpen] = useState(false);
  return (
    <div className="transcript-fold">
      <button
        type="button"
        className="transcript-fold-button"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => setOpen(!open)}
      >
        {open ? "Hide" : "Show"} {props.label.toLowerCase()}{" "}
        <span className="muted">({props.detail})</span>
      </button>
      {open && (
        <div id={id} className="transcript-fold-body">
          {props.children}
        </div>
      )}
    </div>
  );
}

/** A text from the core or an agent, as text only, with the count of characters that do not show. */
export function ClipBox(props: { clip: Clip; fromEnd?: boolean }): JSX.Element {
  const { clip: value } = props;
  const note =
    value.cut > 0 ? (
      <p className="muted transcript-cut">
        {value.cut.toLocaleString("en-US")} {props.fromEnd === true ? "earlier" : "more"} characters
        are not shown.
      </p>
    ) : null;
  return (
    <>
      {props.fromEnd === true && note}
      <pre className="transcript-box transcript-untrusted" dir="auto">
        {boxText(value.text)}
      </pre>
      {props.fromEnd !== true && note}
    </>
  );
}

/** One row of a turn, in the look of the drawer (the default) or of the agent window. */
export function RowItem(props: { row: Row; look?: RowLook }): JSX.Element {
  const { row } = props;
  const terminal = props.look === "terminal";
  switch (row.kind) {
    case "text":
      return (
        <div className={`transcript-row transcript-text${terminal ? " transcript-term-text" : ""}`}>
          <ClipBox clip={row.text} />
        </div>
      );
    case "tool":
      return terminal ? <TerminalTool row={row} /> : <DrawerTool row={row} />;
    case "result":
      return terminal ? (
        <div className="transcript-row transcript-term-tool">
          <p className="transcript-term-call">
            <span className="transcript-row-label">Tool result</span>
          </p>
          <TerminalResult result={row.result} />
        </div>
      ) : (
        <div className="transcript-row transcript-tool">
          <p className="transcript-row-title">
            <span className="transcript-row-label">Tool result</span> · {resultLabel(row.result)}
          </p>
          <Fold
            label="Result"
            detail={sizeText(row.result.summary.text.length + row.result.summary.cut)}
          >
            <ClipBox clip={row.result.summary} />
          </Fold>
        </div>
      );
    case "permission":
      return (
        <p className={`transcript-row transcript-permission${row.bus ? " transcript-bus" : ""}`}>
          <span className="transcript-row-label">Permission</span>{" "}
          <bdi className="transcript-untrusted">{row.tool}</bdi>: {row.text}
        </p>
      );
    case "steered":
      // Folded, like the input of the turn.
      return (
        <div className="transcript-row transcript-steered">
          <p className="transcript-row-title">
            <span className="transcript-row-label">Urgent message</span>
          </p>
          <Fold label="Message" detail={sizeText(row.text.text.length + row.text.cut)}>
            <ClipBox clip={row.text} />
          </Fold>
        </div>
      );
    case "error":
      return (
        <div className="transcript-row transcript-error">
          <span className="transcript-row-label">Error</span>
          <ClipBox clip={row.text} />
        </div>
      );
    case "plan":
      return <PlanRow row={row} />;
    case "subagent":
      return (
        <div className="transcript-row transcript-subagent">
          <p className="transcript-row-title">
            <span className="transcript-row-label">Subagent</span> of tool call{" "}
            <bdi className="transcript-untrusted">{row.parent}</bdi>
          </p>
          <SubagentFold texts={[{ idx: row.idx, text: row.text }]} />
        </div>
      );
    case "other":
      return (
        <div className="transcript-row transcript-other">
          <span className="transcript-row-label">
            Row <bdi className="transcript-untrusted">{row.label}</bdi>
          </span>
          <ClipBox clip={row.text} />
        </div>
      );
    default:
      return unknownRow(row);
  }
}

function unknownRow(_row: never): JSX.Element {
  return <p className="transcript-row muted">An unknown row.</p>;
}

type ToolRow = Extract<Row, { kind: "tool" }>;
type PlanRowData = Extract<Row, { kind: "plan" }>;

/** The mark and the words of each status of a step of a plan. */
const PLAN_MARKS: Record<PlanMark, { mark: string; words: string }> = {
  completed: { mark: "✓", words: "completed" },
  in_progress: { mark: "◐", words: "in progress" },
  pending: { mark: "○", words: "pending" },
  other: { mark: "?", words: "unknown status" },
};

/** The steps of a plan as a list, with the explanation before them. */
function PlanList(props: { row: PlanRowData }): JSX.Element {
  const { row } = props;
  return (
    <>
      {row.explanation !== null && row.explanation.text.length > 0 && (
        <ClipBox clip={row.explanation} />
      )}
      {row.steps.length === 0 ? (
        <p className="muted transcript-plan-empty">No steps.</p>
      ) : (
        <ul className="transcript-plan-steps">
          {row.steps.map((step, index) => {
            const { mark, words } = PLAN_MARKS[step.status];
            return (
              // The steps of one plan never move: the index is a stable key.
              // biome-ignore lint/suspicious/noArrayIndexKey: a fixed list of one row
              <li key={index} className={`transcript-plan-step transcript-plan-${step.status}`}>
                <span className="transcript-plan-mark" aria-hidden="true">
                  {mark}
                </span>{" "}
                <span className="transcript-plan-words">{words}: </span>
                <bdi className="transcript-untrusted">{boxText(step.step.text)}</bdi>
                {step.step.cut > 0 && <span className="muted">…</span>}
              </li>
            );
          })}
        </ul>
      )}
      {row.stepsCut > 0 && (
        <p className="muted transcript-cut">
          {row.stepsCut.toLocaleString("en-US")} more steps are not shown.
        </p>
      )}
    </>
  );
}

/** #459, issue 5 (b): a plan. The newest plan of the turn is open, each earlier one folded. */
function PlanRow(props: { row: PlanRowData }): JSX.Element {
  const { row } = props;
  const count = row.steps.length + row.stepsCut;
  const detail = count === 1 ? "1 step" : `${count.toLocaleString("en-US")} steps`;
  return (
    <div className={`transcript-row transcript-plan${row.latest ? "" : " transcript-plan-old"}`}>
      <p className="transcript-row-title">
        <span className="transcript-row-label">Plan</span>
        {!row.latest && <span className="muted"> · an earlier version</span>}
      </p>
      {row.latest ? (
        <PlanList row={row} />
      ) : (
        <Fold label="Plan" detail={detail}>
          <PlanList row={row} />
        </Fold>
      )}
    </div>
  );
}

/** #459, issue 5 (c): the text of a subagent, folded. */
function SubagentFold(props: { texts: readonly SubagentClip[] }): JSX.Element | null {
  const { texts } = props;
  if (texts.length === 0) return null;
  const length = texts.reduce((sum, item) => sum + item.text.text.length + item.text.cut, 0);
  return (
    <div className="transcript-subagent-text">
      <Fold label="Subagent text" detail={sizeText(length)}>
        {texts.map((item) => (
          <ClipBox key={item.idx} clip={item.text} />
        ))}
      </Fold>
    </div>
  );
}

/** A tool call in the look of the drawer: a label, then the input and the result folded. */
function DrawerTool(props: { row: ToolRow }): JSX.Element {
  const { row } = props;
  return (
    <div className={`transcript-row transcript-tool${row.bus ? " transcript-bus" : ""}`}>
      <p className="transcript-row-title">
        <span className="transcript-row-label">{row.bus ? "Bus tool" : "Tool"}</span>{" "}
        <bdi className="transcript-untrusted">{row.name}</bdi>
        {row.result !== null && <> · {resultLabel(row.result)}</>}
      </p>
      <Fold label="Input" detail={sizeText(row.input.text.length + row.input.cut)}>
        <ClipBox clip={row.input} />
      </Fold>
      {row.result !== null && (
        <Fold
          label="Result"
          detail={sizeText(row.result.summary.text.length + row.result.summary.cut)}
        >
          <ClipBox clip={row.result.summary} />
        </Fold>
      )}
      <SubagentFold texts={row.subagent} />
    </div>
  );
}

/**
 * A tool call in the look of a terminal: `● <name>(<summary>)`, the full
 * input folded under it, and the result under the call. A bus tool keeps its
 * own style.
 */
function TerminalTool(props: { row: ToolRow }): JSX.Element {
  const { row } = props;
  return (
    <div className={`transcript-row transcript-term-tool${row.bus ? " transcript-bus" : ""}`}>
      <p className="transcript-term-call">
        <span className="transcript-term-mark" aria-hidden="true">
          ●
        </span>{" "}
        <bdi className="transcript-untrusted">{row.name}</bdi>(
        <bdi className="transcript-untrusted">{row.summary}</bdi>)
        {row.bus && <span className="muted"> · bus tool</span>}
      </p>
      <Fold label="Input" detail={sizeText(row.input.text.length + row.input.cut)}>
        <ClipBox clip={row.input} />
      </Fold>
      {row.result !== null && <TerminalResult result={row.result} />}
      <SubagentFold texts={row.subagent} />
    </div>
  );
}

/**
 * A tool result under its call (`⎿`): its first `RESULT_HEAD_LINES` lines,
 * and "+N lines" to unfold the rest of the stored result. A failed result is
 * red.
 */
/** The text of the button that shows the rest of a result. */
function moreText(lines: number, units: number): string {
  if (lines > 0) return `+${lines} ${lines === 1 ? "line" : "lines"}`;
  return `+${units} ${units === 1 ? "character" : "characters"}`;
}

function TerminalResult(props: { result: ToolResult }): JSX.Element {
  const { result } = props;
  const [open, setOpen] = useState(false);
  const { head, more, rest } = headLines(result.summary.text, RESULT_HEAD_LINES);
  const failed = result.ok === false;
  const folds = rest > 0;
  const shown: Clip = open || !folds ? result.summary : { text: head, cut: 0 };
  return (
    <div className={`transcript-term-result${failed ? " transcript-term-failed" : ""}`}>
      <span className="transcript-term-mark" aria-hidden="true">
        ⎿
      </span>
      <div className="transcript-term-result-body">
        {failed && <p className="transcript-row-label">Failed</p>}
        {shown.text.length === 0 && shown.cut === 0 ? (
          <p className="muted transcript-term-empty">No output.</p>
        ) : (
          <ClipBox clip={shown} />
        )}
        {folds && (
          <button
            type="button"
            className="transcript-fold-button"
            aria-expanded={open}
            onClick={() => setOpen(!open)}
          >
            {open ? "Show less" : moreText(more, rest)}
          </button>
        )}
      </div>
    </div>
  );
}
