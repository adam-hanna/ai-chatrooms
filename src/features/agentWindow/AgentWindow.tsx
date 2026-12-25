// The agent output window (#459, docs/design-agent-view.md, sections 3 and
// 4): the full output history of one agent, as close to the terminal of its
// CLI as the stored rows permit, live while a turn runs.
//
// Read-only, with one control: Stop turn (the Stop turn of the human). Each
// other control stays in the main window.
//
// The order is the order of a terminal: the oldest turn at the top, the
// newest row at the bottom. When the view is at the bottom, new rows keep
// the bottom in view. When the user scrolls up, the view stays, and "Jump to
// newest" shows the count of rows that came. "Load older turns" at the top
// reads the page before the first turn, and the view keeps its place.
//
// The place of the reader. WebKit has no CSS scroll anchoring, so the view
// keeps the place itself. After "Load older turns", the old first turn stays
// at the same height in the view: the view measures that turn, not the
// total height (turns can also leave at the bottom). While the view does not
// follow, the first shown row of each turn stays: new rows only come below.
//
// The cost of a render. A text activity comes each 50 ms while the agent
// writes. Only the turn of the live tail renders again: `TurnBlock` is a
// `memo`, its rows parse once for each change of the rows, and the clock of
// the turn lines changes once a minute.
//
// #459, issue 5 (d): a compaction, a restart and a control of the moderator
// show as a mark line after the turn that ran before it (`placeMarks`).

import {
  type JSX,
  memo,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomEventView } from "../../bindings/RoomEventView";
import type { RoomState } from "../../bindings/RoomState";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { boxText } from "../approvals/inputView";
import { clockTime, ERROR_TEXT_LIMIT, firstChars, stateLabel } from "../members/memberText";
import type { Part } from "../timeline/describe";
import { ClipBox, Fold, RowItem, sizeText } from "../transcript/rows";
import {
  clip,
  INPUT_LIMIT,
  MAX_SHOWN_TURNS,
  ROW_STEP,
  rowsOf,
  TURN_STEP,
  triggerLabel,
  turnStateLabel,
  turnWindow,
  usageText,
} from "../transcript/transcriptView";
import { agentWindowApi } from "./api";
import {
  type AgentWindowApi,
  type AgentWindowController,
  createAgentWindowController,
} from "./controller";
import { type AgentWindowState, markLook, markParts, placeMarks } from "./state";
import "../transcript/transcript.css";
import "./agentWindow.css";

/** The distance from the bottom, in pixels, that still counts as "at the bottom". */
export const BOTTOM_SLACK = 32;

/** The time between two changes of the clock of the turn lines, in milliseconds. */
export const CLOCK_STEP_MS = 60_000;

/** The texts of the window that a test reads. */
export const TEXTS = {
  removed: "This agent was removed.",
  roomDeleted: "The room of this agent is deleted.",
  newSession: "New session",
  jump: "Jump to newest",
  loadOlder: "Load older turns",
  noTurns: "This agent has no turns yet.",
  reading: "Reading the history…",
  firstTurn: "The first turn of the agent.",
  turnEnded: "The turn ended.",
  turnStarted: "A new turn started.",
} as const;

/** The text that the status line says for `count` new rows. */
export function newRowsText(count: number): string {
  return `${count} new ${count === 1 ? "row" : "rows"}.`;
}

/** The current time, changed at most once each `CLOCK_STEP_MS`. */
function useClock(): Date {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(new Date()), CLOCK_STEP_MS);
    return () => window.clearInterval(timer);
  }, []);
  return now;
}

/** The top of the turn `turnId` in the scroll box, in pixels from the top of the box. */
function turnTop(box: HTMLElement, turnId: string): number | null {
  for (const element of box.querySelectorAll<HTMLElement>("[data-turn]")) {
    if (element.dataset.turn === turnId) {
      return element.getBoundingClientRect().top - box.getBoundingClientRect().top;
    }
  }
  return null;
}

const ROOM_STATE_TEXT: Record<RoomState, string> = {
  running: "running",
  paused: "paused",
  closed: "closed",
};

/** The window of the agent `memberId`. `api` is read one time, at the first render. */
export function AgentWindow(props: {
  memberId: string;
  api?: AgentWindowApi | undefined;
}): JSX.Element {
  const [controller] = useState(() =>
    createAgentWindowController(props.memberId, props.api ?? agentWindowApi),
  );
  const state = useSyncExternalStore(controller.subscribe, controller.getState);
  useEffect(() => controller.start(), [controller]);
  // A resync that the core could not send waits for the next event, and a
  // quiet agent sends none. So read again when the window comes to the front.
  useEffect(() => {
    const again = () => {
      if (document.visibilityState === "visible") controller.refresh();
    };
    window.addEventListener("focus", again);
    document.addEventListener("visibilitychange", again);
    return () => {
      window.removeEventListener("focus", again);
      document.removeEventListener("visibilitychange", again);
    };
  }, [controller]);
  return <AgentWindowView state={state} controller={controller} />;
}

function AgentWindowView(props: {
  state: AgentWindowState;
  controller: AgentWindowController;
}): JSX.Element {
  const { state, controller } = props;
  const body = useRef<HTMLElement>(null);
  // The old first turn and its top in the box before "Load older turns".
  // Each render until the load ends puts that turn back at that top.
  // `done`: the load ended; the next layout clears the anchor.
  const anchor = useRef<{ turnId: string; top: number; done: boolean } | null>(null);
  const [loading, setLoading] = useState(false);
  const [olderFailure, setOlderFailure] = useState<string | null>(null);
  // `null`: the shown turns follow the newest ones. A number: the index of
  // the first shown turn, so that new turns at the end do not move the view.
  const [windowStart, setWindowStart] = useState<number | null>(null);
  const { start, olderHidden, newerHidden } = turnWindow(state.turns.length, windowStart);
  const shown = state.turns.slice(start, start + MAX_SHOWN_TURNS);
  const followRef = useRef(state.follow);
  followRef.current = state.follow;
  const startRef = useRef(start);
  startRef.current = start;

  const onScroll = useCallback(() => {
    const element = body.current;
    if (element === null) return;
    const atBottom =
      element.scrollHeight - element.scrollTop - element.clientHeight <= BOTTOM_SLACK;
    if (atBottom !== followRef.current) {
      // The view stops following: the shown turns stay where they are.
      setWindowStart(atBottom ? null : startRef.current);
      controller.setFollow(atBottom);
    }
  }, [controller]);

  // After each render: keep the place of the reader after older turns came
  // at the top, or keep the bottom in view.
  useLayoutEffect(() => {
    const element = body.current;
    if (element === null) return;
    const saved = anchor.current;
    if (saved !== null) {
      const top = turnTop(element, saved.turnId);
      if (top !== null && top !== saved.top) element.scrollTop += top - saved.top;
      if (saved.done) anchor.current = null;
      return;
    }
    if (state.follow) {
      element.scrollTop = element.scrollHeight;
    }
  });

  function jump(): void {
    setWindowStart(null);
    controller.setFollow(true);
    const element = body.current;
    if (element !== null) element.scrollTop = element.scrollHeight;
  }

  async function loadOlder(): Promise<void> {
    if (loading) return;
    const element = body.current;
    const first = shown[0]?.id;
    const top = element === null || first === undefined ? null : turnTop(element, first);
    anchor.current =
      first === undefined || top === null ? null : { turnId: first, top, done: false };
    setLoading(true);
    setOlderFailure(null);
    try {
      await controller.loadOlder();
      setWindowStart(0);
    } catch (reason: unknown) {
      setOlderFailure(firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT));
    } finally {
      if (anchor.current !== null) anchor.current.done = true;
      setLoading(false);
    }
  }

  function move(side: "older" | "newer"): void {
    setWindowStart(
      side === "older"
        ? Math.max(0, start - TURN_STEP)
        : start + TURN_STEP >= state.turns.length - MAX_SHOWN_TURNS
          ? null
          : start + TURN_STEP,
    );
  }

  const tail = state.liveTail;
  const tailTurnShown = tail !== null && shown.some((turn) => turn.id === tail.turnId);
  const now = useClock();
  const header = state.header;
  const said = useStatusText(state);
  const placed = useMemo(
    () => placeMarks(state.turns, state.marks, state.fromStart),
    [state.turns, state.marks, state.fromStart],
  );

  return (
    <div className="agent-window">
      <WindowHeader state={state} controller={controller} />
      {state.gone === "roomDeleted" && (
        <p className="notice notice-error agent-window-notice" role="status">
          {TEXTS.roomDeleted}
        </p>
      )}
      {state.gone === "removed" && (
        <p className="notice agent-window-notice" role="status">
          {TEXTS.removed}
        </p>
      )}
      {state.readError !== null && state.gone !== "roomDeleted" && (
        <div className="notice notice-error agent-window-notice" role="alert">
          <span>
            The history could not be read:{" "}
            <span className="transcript-untrusted" dir="auto">
              {firstChars(errorText(state.readError), ERROR_TEXT_LIMIT)}
            </span>
          </span>{" "}
          <button type="button" onClick={() => controller.refresh()}>
            Read again
          </button>
        </div>
      )}
      <p className="agent-window-status" role="status">
        {said}
      </p>
      <main
        className="agent-window-body"
        ref={body}
        onScroll={onScroll}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: the scroll box of the history takes the keys of the keyboard from the first focus (WebKit).
        tabIndex={0}
        aria-label={header === null ? "History" : `History of ${header.member.name}`}
      >
        <div className="agent-window-older">
          {olderHidden > 0 ? (
            <p className="muted">
              {olderHidden} older turns are loaded and not shown.{" "}
              <button type="button" onClick={() => move("older")}>
                Show older turns
              </button>
            </p>
          ) : (
            state.turns.length > 0 &&
            !state.fromStart &&
            state.gone !== "roomDeleted" && (
              <button type="button" aria-disabled={loading} onClick={() => void loadOlder()}>
                {loading ? "Loading…" : TEXTS.loadOlder}
              </button>
            )
          )}
          {olderFailure !== null && (
            <p className="field-error" role="alert">
              The older turns could not be read:{" "}
              <span className="transcript-untrusted" dir="auto">
                {olderFailure}
              </span>
            </p>
          )}
        </div>
        {state.turns.length === 0 ? (
          <p className="muted agent-window-empty">
            {state.fromStart ? TEXTS.noTurns : TEXTS.reading}
          </p>
        ) : (
          <>
            {state.fromStart && olderHidden === 0 && (
              <p className="muted agent-window-start">{TEXTS.firstTurn}</p>
            )}
            {olderHidden === 0 && header !== null && (
              <Marks marks={placed.before} member={header.member} now={now} />
            )}
            <ol className="agent-window-turns">
              {shown.map((turn) => (
                <li key={turn.id} data-turn={turn.id}>
                  {turn.sessionStart && <p className="agent-window-session">{TEXTS.newSession}</p>}
                  <TurnBlock
                    turn={turn}
                    now={now}
                    follow={state.follow}
                    tail={tail !== null && tail.turnId === turn.id ? tail.text : null}
                  />
                  {header !== null && (
                    <Marks
                      marks={placed.after.get(turn.id) ?? []}
                      member={header.member}
                      now={now}
                    />
                  )}
                </li>
              ))}
            </ol>
            {newerHidden > 0 && (
              <p className="muted">
                {newerHidden} newer turns are not shown.{" "}
                <button type="button" onClick={() => move("newer")}>
                  Show newer turns
                </button>
              </p>
            )}
          </>
        )}
        {tail !== null && !tailTurnShown && newerHidden === 0 && <LiveTail text={tail.text} />}
      </main>
      {!state.follow && (
        <button type="button" className="agent-window-jump" onClick={jump}>
          {TEXTS.jump}
          {state.unseen > 0 && ` (${state.unseen} new ${state.unseen === 1 ? "row" : "rows"})`}
        </button>
      )}
    </div>
  );
}

/**
 * The text of the polite status line: it changes only when a row comes, a
 * turn ends or a new turn starts, never for each part of the live text.
 */
function useStatusText(state: AgentWindowState): string {
  const newest = state.turns.at(-1);
  const id = newest?.id ?? null;
  const rows = newest?.events.length ?? 0;
  const ended = newest !== undefined && newest.endedAt !== null;
  const last = useRef<{ id: string | null; rows: number; ended: boolean } | null>(null);
  const [said, setSaid] = useState("");
  useEffect(() => {
    const before = last.current;
    last.current = { id, rows, ended };
    // The first page and an empty list say nothing.
    if (before === null || before.id === null || id === null) return;
    if (id !== before.id) {
      setSaid(TEXTS.turnStarted);
    } else if (ended && !before.ended) {
      setSaid(TEXTS.turnEnded);
    } else if (rows > before.rows) {
      setSaid(newRowsText(rows - before.rows));
    }
  }, [id, rows, ended]);
  return said;
}

/** The header: the member, its state, its room, and Stop turn. */
function WindowHeader(props: {
  state: AgentWindowState;
  controller: AgentWindowController;
}): JSX.Element {
  const { header, gone } = props.state;
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  if (header === null) {
    return (
      <header className="agent-window-header">
        <h1>Agent</h1>
      </header>
    );
  }
  const { member } = header;
  const running = member.state === "running" || member.state === "needs_approval";
  const canStop = running && gone === null;
  async function stop(): Promise<void> {
    if (busy) return;
    setBusy(true);
    setFailure(null);
    try {
      await props.controller.stopTurn();
    } catch (reason: unknown) {
      setFailure(firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT));
    } finally {
      setBusy(false);
    }
  }
  return (
    <header className="agent-window-header">
      <div className="agent-window-title">
        <h1>
          <bdi className="transcript-untrusted">{member.name}</bdi>
          {member.role.length > 0 && (
            <span className="agent-window-role">
              {" "}
              <bdi className="transcript-untrusted">{firstChars(member.role, 80)}</bdi>
            </span>
          )}
        </h1>
        <p className="agent-window-facts">
          {member.isModerator && "Moderator · "}
          {stateLabel(member.state)} · Room{" "}
          <bdi className="transcript-untrusted">{header.roomName}</bdi>
          {header.roomState !== "running" &&
            ` (${ROOM_STATE_TEXT[header.roomState] ?? header.roomState})`}
        </p>
      </div>
      {canStop && (
        <div className="agent-window-actions">
          <button type="button" aria-disabled={busy} onClick={() => void stop()}>
            Stop turn
          </button>
          {failure !== null && (
            <span className="field-error" role="alert">
              The turn could not stop: {failure}
            </span>
          )}
        </div>
      )}
    </header>
  );
}

/** A text of parts: each member name in a `bdi`. */
function PartsText(props: { parts: readonly Part[] }): JSX.Element {
  return (
    <>
      {props.parts.map((part, index) =>
        typeof part === "string" ? (
          part
        ) : (
          // biome-ignore lint/suspicious/noArrayIndexKey: the parts of one fixed line
          <bdi key={index} className="transcript-untrusted">
            {part.name}
          </bdi>
        ),
      )}
    </>
  );
}

/** #459, issue 5 (d): the mark lines of a compaction, a restart or a control of the moderator. */
function Marks(props: {
  marks: readonly RoomEventView[];
  member: MemberView;
  now: Date;
}): JSX.Element | null {
  if (props.marks.length === 0) return null;
  return (
    <>
      {props.marks.map((mark) => {
        const look = markLook(mark);
        return (
          <p
            key={mark.id}
            className={`agent-window-mark${look === "plain" ? "" : ` agent-window-mark-${look}`}`}
            data-mark={mark.kind.type}
          >
            <span aria-hidden="true">— </span>
            <PartsText parts={markParts(mark, props.member)} />
            <span className="muted"> · {clockTime(mark.createdAt, props.now)}</span>
          </p>
        );
      })}
    </>
  );
}

/** The text of the running turn that is not a stored row yet. */
function LiveTail(props: { text: string }): JSX.Element {
  return (
    <pre
      className="transcript-box transcript-untrusted agent-window-live"
      dir="auto"
      aria-live="off"
    >
      {boxText(props.text)}
    </pre>
  );
}

/**
 * One turn: a line with the trigger, the state, the time and the usage; the
 * turn input folded; the rows in the look of a terminal. A turn with more
 * than `ROW_STEP` rows shows its newest rows, and "Show earlier rows" adds
 * the ones before them. While the view does not follow (`follow` false),
 * the first shown row stays, so that new rows come only below it.
 */
const TurnBlock = memo(function TurnBlock(props: {
  turn: TranscriptTurn;
  now: Date;
  follow: boolean;
  tail: string | null;
}): JSX.Element {
  const { turn } = props;
  const id = useId();
  const rows = useMemo(() => rowsOf(turn.events), [turn.events]);
  const [count, setCount] = useState(ROW_STEP);
  const [frozenFrom, setFrozenFrom] = useState<number | null>(null);
  const newestFrom = Math.max(0, rows.length - count);
  // State from the last render: the first shown row when the follow stopped.
  if (!props.follow && frozenFrom === null) setFrozenFrom(newestFrom);
  if (props.follow && frozenFrom !== null) setFrozenFrom(null);
  const hidden = props.follow ? newestFrom : (frozenFrom ?? newestFrom);
  const usage = usageText(turn);
  function showEarlier(): void {
    setCount((value) => value + ROW_STEP);
    if (!props.follow) setFrozenFrom(Math.max(0, hidden - ROW_STEP));
  }
  return (
    <article className={`agent-turn agent-turn-${turn.state}`} aria-labelledby={`${id}-title`}>
      <h2 id={`${id}-title`} className="agent-turn-title">
        {triggerLabel(turn.trigger)}
        <span className="agent-turn-facts">
          {" · "}
          {turnStateLabel(turn.state)}
          {" · "}
          {clockTime(turn.startedAt, props.now)}
          {usage !== null && ` · ${usage}`}
        </span>
      </h2>
      {turn.input.length > 0 && (
        <Fold label="Input" detail={sizeText(turn.input.length)}>
          <ClipBox clip={clip(turn.input, INPUT_LIMIT)} />
        </Fold>
      )}
      {hidden > 0 && (
        <button type="button" className="transcript-more" onClick={showEarlier}>
          Show earlier rows ({hidden} not shown)
        </button>
      )}
      {rows.length === 0 && props.tail === null ? (
        turn.endedAt !== null && <p className="muted transcript-empty">No rows.</p>
      ) : (
        // biome-ignore lint/a11y/noRedundantRoles: VoiceOver does not read a ul with list-style none as a list.
        <ul className="agent-turn-rows" role="list">
          {rows.slice(hidden).map((row) => (
            <li key={row.idx}>
              <RowItem row={row} look="terminal" />
            </li>
          ))}
        </ul>
      )}
      {props.tail !== null && <LiveTail text={props.tail} />}
    </article>
  );
});
