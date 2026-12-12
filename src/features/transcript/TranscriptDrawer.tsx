// The transcript drawer of one agent (PRD 11.5; docs/design-m3.md, sections
// 13.3 to 13.5).

import {
  type JSX,
  type ReactNode,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import type { MemberActivity } from "../../state/reducer";
import { boxText } from "../approvals/inputView";
import { clockTime, ERROR_TEXT_LIMIT, firstChars } from "../members/memberText";
import {
  type Clip,
  clip,
  clipEnd,
  INPUT_LIMIT,
  LIVE_LIMIT,
  MAX_SHOWN_TURNS,
  ROW_STEP,
  type Row,
  rowsOf,
  type ToolResult,
  toolName,
  triggerLabel,
  turnStateLabel,
  usageText,
} from "./transcriptView";
import "./transcript.css";

export type TranscriptDrawerProps = {
  member: MemberView;
  /** The turns that the drawer read, the oldest first. */
  turns: TranscriptTurn[];
  /** `true`: the first turn of the member is in `turns`. */
  fromStart: boolean;
  /** The live activity of the member, or `null`. */
  activity: MemberActivity | null;
  /** Reads the page before the first turn. Rejects with a `CoreError`. */
  onLoadOlder: () => Promise<void>;
  /** Puts `@name` into the composer. */
  onMessage: (name: string) => void;
  onClose: () => void;
};

/**
 * The transcript of one agent: its turns, the oldest first, each with its
 * trigger, state, time and usage; the turn input folded; the text of the
 * agent; each tool call with its input and result folded (the bus tools
 * `mcp__room__*` in their own style); the permission rows; the errors.
 * "Load older turns" reads the page before the first turn. "Message this
 * agent" puts `@name` into the composer. Escape and Close close the drawer.
 *
 * The UI state holds the turns (`read_transcript`, pages of at most 50
 * turns). A turn shows its first `ROW_STEP` rows, and "Show more rows" adds
 * the next ones. A folded part has no elements until it opens. Each text
 * shows as text only, cut to its limit, with each hidden character as
 * `[U+XXXX]` (`boxText`). The compaction summary of a CLI is never a row:
 * the drivers do not give it (PRD 12).
 *
 * Layout: `RoomView` gives a slot that scrolls. This component has no
 * scroll code, except that it brings the newest turn into view at the first
 * page.
 */
export function TranscriptDrawer(props: TranscriptDrawerProps): JSX.Element {
  const { member, turns, fromStart, activity } = props;
  const id = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const list = useRef<HTMLOListElement>(null);
  const shownOnce = useRef(false);
  const [loading, setLoading] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const running = useRef(false);
  // The member of the drawer now: a reply of a read for another member
  // changes nothing (the user switched the drawer during the read).
  const owner = useRef(member.id);
  // Which end of the cached turns shows when the cache holds more than
  // `MAX_SHOWN_TURNS`: the newest turns, or the oldest after Load older.
  const [anchor, setAnchor] = useState<"end" | "start">("end");
  // The element that had the focus before the drawer took it (the
  // Transcript button of the card). The focus goes back to it at the close.
  const opener = useRef<HTMLElement | null>(null);

  // The drawer takes the focus when it opens, and for each new member. The
  // state of a read of the earlier member ends.
  useLayoutEffect(() => {
    owner.current = member.id;
    const active = document.activeElement;
    if (active instanceof HTMLElement && !active.closest(".transcript-drawer")) {
      opener.current = active;
    }
    heading.current?.focus();
    shownOnce.current = false;
    running.current = false;
    setLoading(false);
    setFailure(null);
    setAnchor("end");
  }, [member.id]);

  // At the close, the focus goes back to the opener when the focus was in
  // the drawer: after the drawer is gone, the focus is on the body. A passive
  // effect cleans up after the commit, when `RoomView` has made the members
  // panel active again.
  useEffect(
    () => () => {
      const active = document.activeElement;
      if ((active === null || active === document.body) && opener.current?.isConnected === true) {
        opener.current.focus();
      }
    },
    [],
  );

  // The first page: bring the newest turn into view.
  useEffect(() => {
    if (shownOnce.current || turns.length === 0) {
      return;
    }
    shownOnce.current = true;
    const last = list.current?.lastElementChild;
    if (last instanceof HTMLElement && typeof last.scrollIntoView === "function") {
      last.scrollIntoView({ block: "end" });
    }
  }, [turns]);

  async function loadOlder(): Promise<void> {
    if (running.current) {
      return;
    }
    const forMember = member.id;
    const mine = () => owner.current === forMember;
    running.current = true;
    setLoading(true);
    setFailure(null);
    try {
      await props.onLoadOlder();
      if (mine()) setAnchor("start");
    } catch (reason: unknown) {
      if (mine()) setFailure(firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT));
    } finally {
      if (mine()) {
        running.current = false;
        setLoading(false);
      }
    }
  }

  // At most `MAX_SHOWN_TURNS` turns in the DOM.
  const hidden = Math.max(0, turns.length - MAX_SHOWN_TURNS);
  const shown =
    hidden === 0 ? turns : anchor === "end" ? turns.slice(hidden) : turns.slice(0, MAX_SHOWN_TURNS);

  const live =
    activity !== null && (member.state === "running" || member.state === "needs_approval")
      ? activity
      : null;
  const now = new Date();

  return (
    <aside
      className="transcript-drawer"
      aria-labelledby={`${id}-title`}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          props.onClose();
        }
      }}
    >
      <header className="transcript-header">
        <h2 id={`${id}-title`} ref={heading} tabIndex={-1}>
          Transcript of <bdi className="transcript-untrusted">{member.name}</bdi>
        </h2>
        <div className="transcript-actions">
          {!member.removed && (
            <button type="button" onClick={() => props.onMessage(member.name)}>
              Message this agent
            </button>
          )}
          <button type="button" onClick={props.onClose}>
            Close
          </button>
        </div>
      </header>
      {turns.length > 0 && !fromStart && (
        <div className="transcript-older">
          <button type="button" aria-disabled={loading} onClick={() => void loadOlder()}>
            {loading ? "Loading…" : "Load older turns"}
          </button>
        </div>
      )}
      {failure !== null && (
        <p className="field-error" role="alert">
          The older turns could not be read:{" "}
          <span className="transcript-untrusted" dir="auto">
            {failure}
          </span>
        </p>
      )}
      {turns.length === 0 ? (
        <p className="muted">
          {fromStart ? "This agent has no turns yet." : "Reading the transcript…"}
        </p>
      ) : (
        <>
          {fromStart && <p className="muted transcript-start">The first turn of the agent.</p>}
          {hidden > 0 && anchor === "end" && (
            <p className="muted transcript-hidden">
              {hidden} older turns are loaded and not shown.{" "}
              <button type="button" onClick={() => setAnchor("start")}>
                Show the oldest turns
              </button>
            </p>
          )}
          <ol className="transcript-turns" ref={list}>
            {shown.map((turn) => (
              <li key={turn.id}>
                <TurnItem turn={turn} now={now} />
              </li>
            ))}
          </ol>
          {hidden > 0 && anchor === "start" && (
            <p className="muted transcript-hidden">
              {hidden} newer turns are not shown.{" "}
              <button type="button" onClick={() => setAnchor("end")}>
                Show the newest turns
              </button>
            </p>
          )}
        </>
      )}
      {live !== null && <LivePart activity={live} />}
    </aside>
  );
}

/** One turn. */
function TurnItem(props: { turn: TranscriptTurn; now: Date }): JSX.Element {
  const { turn } = props;
  const id = useId();
  const rows = rowsOf(turn.events);
  const [shown, setShown] = useState(ROW_STEP);
  const usage = usageText(turn);
  const input = clip(turn.input, INPUT_LIMIT);
  return (
    <section
      className={`transcript-turn transcript-turn-${turn.state}`}
      aria-labelledby={`${id}-title`}
    >
      <h3 id={`${id}-title`} className="transcript-turn-title">
        {triggerLabel(turn.trigger)}
        <span className="transcript-turn-facts">
          {" · "}
          {turnStateLabel(turn.state)}
          {" · "}
          {clockTime(turn.startedAt, props.now)}
          {usage !== null && ` · ${usage}`}
        </span>
      </h3>
      {turn.input.length > 0 && (
        <Fold label="Input" detail={sizeText(turn.input.length)}>
          <ClipBox clip={input} />
        </Fold>
      )}
      {rows.length === 0 ? (
        <p className="muted transcript-empty">No rows.</p>
      ) : (
        // biome-ignore lint/a11y/noRedundantRoles: VoiceOver does not read a ul with list-style none as a list.
        <ul className="transcript-rows" role="list">
          {rows.slice(0, shown).map((row) => (
            <li key={row.idx}>
              <RowItem row={row} />
            </li>
          ))}
        </ul>
      )}
      {rows.length > shown && (
        <button
          type="button"
          className="transcript-more"
          onClick={() => setShown((count) => count + ROW_STEP)}
        >
          Show more rows ({rows.length - shown} not shown)
        </button>
      )}
    </section>
  );
}

function RowItem(props: { row: Row }): JSX.Element {
  const { row } = props;
  switch (row.kind) {
    case "text":
      return (
        <div className="transcript-row transcript-text">
          <ClipBox clip={row.text} />
        </div>
      );
    case "tool":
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
        </div>
      );
    case "result":
      return (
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
    case "error":
      return (
        <div className="transcript-row transcript-error">
          <span className="transcript-row-label">Error</span>
          <ClipBox clip={row.text} />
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

function resultLabel(result: ToolResult): string {
  return result.ok === null ? "result" : result.ok ? "succeeded" : "failed";
}

/** The size of a folded text. */
function sizeText(length: number): string {
  return length === 1 ? "1 character" : `${length.toLocaleString("en-US")} characters`;
}

/**
 * A folded part: a button with `aria-expanded`. The content has no elements
 * until it opens, so a long turn does not fill the DOM.
 */
function Fold(props: { label: string; detail: string; children: ReactNode }): JSX.Element {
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
function ClipBox(props: { clip: Clip; fromEnd?: boolean }): JSX.Element {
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

/** The live text of the running turn (`member://activity`), its newest part. */
function LivePart(props: { activity: MemberActivity }): JSX.Element {
  const { activity } = props;
  const tool = activity.tool === null ? "" : activity.tool.trim();
  const text = clipEnd(activity.text, LIVE_LIMIT);
  return (
    <section className="transcript-live" aria-label="Live turn">
      <p className="transcript-row-title">
        <span className="transcript-row-label">Now</span>
        {tool.length > 0 && (
          <>
            {" "}
            Tool <bdi className="transcript-untrusted">{toolName(tool)}</bdi>
          </>
        )}
      </p>
      {text.text.length > 0 && <ClipBox clip={text} fromEnd />}
    </section>
  );
}
