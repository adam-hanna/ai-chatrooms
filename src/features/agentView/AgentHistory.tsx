// The history of one agent in the view "Agents" (docs/design-agent-view.md,
// sections 3 and 4): each turn of the agent in full, live while a turn runs.
//
// The order is the order of the chat: the oldest turn at the top, the newest
// row at the bottom. When the view is at the bottom, new rows keep the bottom
// in view ("follow"). When the reader moves up, the view stays, and "Jump to
// newest" shows the count of rows that came.
//
// The window of the rows (`historyWindow.ts`). Each text shows in full, so the
// page holds only the rows from a start row to the newest one. The start moves
// up when the reader comes near the top; at the first loaded turn, the view
// reads the page of turns before it.
//
// The place of the reader. WebKit has no CSS scroll anchoring, so the view
// keeps the place itself. It knows the first row in view and the distance of
// that row from the top of the box (`place`). After each render, and after each
// change of a height (the Markdown of a message comes later from a worker), it
// puts that row back at that distance (`settle`).
//
// The follow stops at each move up of the reader, also a small one: with a
// live text each 50 ms, the view would else pull the reader back to the end.
//
// The cost of a render. A text activity comes each 50 ms while the agent
// writes. Only the turn of the live text renders again (`TurnBlock` is a
// `memo`), and in it only a row whose stored rows changed (`RowItem`).
//
// The whole tool results (#490, `wholeRows.ts`). A long result comes with only
// its first part. After each render, each move and each change of a height, the
// view asks for the whole row of each such result near the visible area
// (`readNear`). The text then grows. The component notes the place just before
// that and renders with it, so that `settle` runs in the same step: a scroll
// event between the two would else take a new place in the text that grew.
//
// A compaction, a restart and a control of the moderator show as a mark line
// after the turn that ran before it (`placeMarks`).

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
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { visibleText } from "../approvals/inputView";
import { Markdown } from "../markdown/Markdown";
import { clockTime, ERROR_TEXT_LIMIT, firstChars } from "../members/memberText";
import type { Part } from "../timeline/describe";
import {
  type AgentViewApi,
  createHistoryController,
  DESKTOP_PAGING,
  PHONE_PAGING,
} from "./controller";
import { headKey, isLargeWindow, rowKey, stepBefore, unitsOf, windowStart } from "./historyWindow";
import { BlockToggle, RowItem, TextBlock, ThinkingText, WholeResults } from "./RowItem";
import { type HistoryState, type LiveTail, markLook, markParts, placeMarks } from "./state";
import { type Row, rowsOf, triggerLabel, turnStateLabel, usageText } from "./turnRows";
import { createWholeRows, type RowId } from "./wholeRows";

/** The distance from the bottom, in pixels, at which a move down starts the follow again. */
export const BOTTOM_SLACK = 32;

/** The distance from the top, in pixels, at which older rows come. */
export const TOP_SLACK = 600;

/** The distance from the visible area, in pixels, at which the whole text of a long result comes. */
export const NEAR_SLACK = 2000;

/** The time between two changes of the clock of the turn lines, in milliseconds. */
export const CLOCK_STEP_MS = 60_000;

/** The texts of the history that a test reads. */
export const TEXTS = {
  newSession: "New session",
  jump: "Jump to newest",
  /** #515: the core dropped live activities of this part (`state.ts`). */
  liveGap: "Some of this live text did not arrive. The view asks for it again.",
  loadOlder: "Load older turns",
  loading: "Loading older turns",
  noTurns: "This agent has no turns yet.",
  reading: "Reading the history",
  firstTurn: "The first turn of the agent.",
  partOfTurn: "Earlier rows of this turn show when you scroll up.",
  turnEnded: "The turn ended.",
  turnStarted: "A new turn started.",
} as const;

/** The first unit in view (`historyWindow.ts`), and its distance from the top of the box. */
type Place = { key: string; offset: number };

/** The current time, changed at most once each `CLOCK_STEP_MS`. */
function useClock(): Date {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(new Date()), CLOCK_STEP_MS);
    return () => window.clearInterval(timer);
  }, []);
  return now;
}

/** The elements of the units, in their order. */
function unitElements(box: HTMLElement): HTMLElement[] {
  return [...box.querySelectorAll<HTMLElement>("[data-unit]")];
}

/** The first unit whose end is in view or below it. The units do not overlap, so half steps find it. */
function placeOf(box: HTMLElement): Place | null {
  const top = box.getBoundingClientRect().top;
  const elements = unitElements(box);
  let low = 0;
  let high = elements.length - 1;
  while (low < high) {
    const middle = (low + high) >> 1;
    const element = elements[middle];
    if (element !== undefined && element.getBoundingClientRect().bottom <= top) low = middle + 1;
    else high = middle;
  }
  const first = elements[low];
  if (first?.dataset.unit === undefined) return null;
  return { key: first.dataset.unit, offset: first.getBoundingClientRect().top - top };
}

/** The distance of the unit `key` from the top of the box, or `null` when it is not in the page. */
function offsetOf(box: HTMLElement, key: string): number | null {
  const element = unitElements(box).find((item) => item.dataset.unit === key);
  return element === undefined
    ? null
    : element.getBoundingClientRect().top - box.getBoundingClientRect().top;
}

/** Tells if the rows from the unit `key` to the end fill the box and the space where older rows come. */
function fillsBox(
  box: HTMLElement | null,
  content: HTMLElement | null,
  key: string | undefined,
): boolean {
  if (box === null || content === null || key === undefined) return false;
  const offset = offsetOf(box, key);
  if (offset === null) return false;
  const end = content.getBoundingClientRect().bottom - box.getBoundingClientRect().top;
  return end - offset > box.clientHeight + TOP_SLACK;
}

/** The blocks near the visible area that show only the first part of their text, the nearest one first. */
function nearRests(box: HTMLElement): RowId[] {
  const top = box.getBoundingClientRect().top;
  const bottom = top + box.clientHeight;
  const near: { row: RowId; distance: number }[] = [];
  for (const element of box.querySelectorAll<HTMLElement>("[data-rest]")) {
    const rect = element.getBoundingClientRect();
    const distance = Math.max(0, rect.top - bottom, top - rect.bottom);
    const key = element.dataset.rest ?? "";
    const slash = key.lastIndexOf("/");
    if (distance <= NEAR_SLACK) {
      near.push({
        row: { turnId: key.slice(0, slash), idx: Number(key.slice(slash + 1)) },
        distance,
      });
    }
  }
  return near.sort((a, b) => a.distance - b.distance).map((item) => item.row);
}

function distanceToEnd(box: HTMLElement): number {
  return box.scrollHeight - box.scrollTop - box.clientHeight;
}

/**
 * The history of `member`. `active` is `false` while the room shows the chat:
 * the reads go on, and the page changes only when the view shows again. `api`
 * is read one time, at the first render: give the component a `key` for each
 * member.
 */
export function AgentHistory(props: {
  member: MemberView;
  active: boolean;
  api: AgentViewApi;
}): JSX.Element {
  const { member, active } = props;
  // The phone form: pages of 5 turns, and no whole result by itself
  // (docs/design-phone.md, section 6.5).
  const phone = platform.form === "phone";
  const [controller] = useState(() =>
    createHistoryController(member.id, props.api, phone ? PHONE_PAGING : DESKTOP_PAGING),
  );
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
  const shownState = useRef(controller.getState());
  const state = useSyncExternalStore(controller.subscribe, () => {
    if (active) shownState.current = controller.getState();
    return shownState.current;
  });

  const box = useRef<HTMLElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const place = useRef<Place | null>(null);
  const lastTop = useRef(0);
  const follow = useRef(state.follow);
  const [wholeRows] = useState(() =>
    createWholeRows(
      ({ turnId, idx }) => props.api.readTurnRow(member.id, turnId, idx),
      (text) => firstChars(text, ERROR_TEXT_LIMIT),
    ),
  );
  useEffect(() => wholeRows.start(), [wholeRows]);
  const onWholeRows = useCallback(
    (listener: () => void) =>
      wholeRows.subscribeAll(() => {
        if (box.current !== null && !follow.current) place.current = placeOf(box.current);
        listener();
      }),
    [wholeRows],
  );
  useSyncExternalStore(onWholeRows, wholeRows.version);
  // A block opened or closed: the view can now be at the end.
  const toggled = useRef(false);
  const loading = useRef(false);
  const [isLoading, setIsLoading] = useState(false);
  const [olderFailure, setOlderFailure] = useState<string | null>(null);
  const [startKey, setStartKey] = useState<string | null>(null);

  const units = useMemo(() => unitsOf(state.turns), [state.turns]);
  const start = windowStart(units, startKey);

  const setFollow = useCallback(
    (next: boolean) => {
      follow.current = next;
      controller.setFollow(next);
    },
    [controller],
  );

  /** Puts the end, or the place of the reader, back in view. */
  const settle = useCallback(() => {
    const element = box.current;
    if (element === null) return;
    if (follow.current) {
      element.scrollTop = element.scrollHeight;
    } else if (place.current !== null) {
      const offset = offsetOf(element, place.current.key);
      if (offset === null) {
        place.current = placeOf(element);
      } else if (Math.abs(offset - place.current.offset) >= 1) {
        element.scrollTop += offset - place.current.offset;
      }
    }
    lastTop.current = element.scrollTop;
    if (toggled.current) {
      toggled.current = false;
      if (!follow.current && distanceToEnd(element) <= 1) setFollow(true);
    }
  }, [setFollow]);

  /** Shows older rows: one step of the loaded ones, or the page of turns before them. */
  const showOlder = async (): Promise<void> => {
    if (loading.current) return;
    if (start > 0) {
      setStartKey(units[stepBefore(units, start)]?.key ?? null);
      return;
    }
    if (state.fromStart || state.turns.length === 0) return;
    loading.current = true;
    setIsLoading(true);
    setOlderFailure(null);
    try {
      await controller.loadOlder();
    } catch (reason: unknown) {
      setOlderFailure(firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT));
    } finally {
      loading.current = false;
      setIsLoading(false);
    }
  };

  /** Shows older rows when the reader is near the top. An error waits for the button. */
  const nearTop = () => {
    const element = box.current;
    if (!active || element === null || element.clientHeight === 0) return;
    if (element.scrollTop < TOP_SLACK && olderFailure === null) void showOlder();
  };
  /** Reads the whole results near the visible area. */
  const readNear = () => {
    const element = box.current;
    if (phone || !active || element === null || element.clientHeight === 0) return;
    wholeRows.want(nearRests(element));
  };
  const fill = () => {
    nearTop();
    readNear();
  };
  const fillRef = useRef(fill);

  // After each render: keep the place, then fill the part above the view.
  useLayoutEffect(() => {
    fillRef.current = fill;
    settle();
    fill();
  });

  // A row that left the page needs no whole result.
  useEffect(() => {
    const shown = new Set(units.slice(start).map((unit) => unit.key));
    const owner = new Map<string, string>();
    for (const turn of state.turns) {
      for (const row of rowsOf(turn.events)) {
        for (const event of row.sources) {
          if (event.cutBytes !== undefined) {
            owner.set(rowKey(turn.id, event), rowKey(turn.id, row));
          }
        }
      }
    }
    wholeRows.retain((row) => shown.has(owner.get(rowKey(row.turnId, row)) ?? ""));
  }, [units, start, state.turns, wholeRows]);

  // The first row of the window stays, so that new rows do not move it. At
  // the newest row, a window that grew too large drops its oldest rows. It
  // keeps them when the rows after them do not fill the box: "Load older
  // turns" would else add rows that leave the page at once (a collapsed row
  // is large and low).
  useLayoutEffect(() => {
    if (units.length === 0) return;
    const first = windowStart(units, startKey);
    let next = first;
    if (state.follow && isLargeWindow(units, first)) {
      const last = stepBefore(units, units.length);
      if (fillsBox(box.current, content.current, units[last]?.key)) next = last;
    }
    const key = units[next]?.key ?? null;
    // `nearTop` can have set an older start in this same commit: that one stays.
    setStartKey((current) => (current === startKey ? key : current));
  }, [units, startKey, state.follow]);

  // A height can change with no render of this component: the Markdown of a
  // message, or the size of the window.
  useEffect(() => {
    if (box.current === null || content.current === null) return;
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      settle();
      fillRef.current();
    });
    observer.observe(box.current);
    observer.observe(content.current);
    return () => observer.disconnect();
  }, [settle]);

  const onScroll = () => {
    const element = box.current;
    if (element === null) return;
    const moved = element.scrollTop - lastTop.current;
    lastTop.current = element.scrollTop;
    const distance = distanceToEnd(element);
    if (distance <= 1 || (moved > 0 && distance <= BOTTOM_SLACK)) {
      if (!follow.current) setFollow(true);
    } else if (moved < 0 && follow.current) {
      setFollow(false);
    }
    place.current = placeOf(element);
    fill();
  };

  const onToggle = useCallback(
    (target: HTMLElement) => {
      const element = box.current;
      const key = target.closest<HTMLElement>("[data-unit]")?.dataset.unit;
      if (element === null || key === undefined) return;
      // The top of a row that starts above the view comes to the top of it.
      place.current = { key, offset: Math.max(0, offsetOf(element, key) ?? 0) };
      toggled.current = true;
      setFollow(false);
    },
    [setFollow],
  );

  const jump = () => {
    setFollow(true);
    settle();
    box.current?.focus({ preventScroll: true });
  };

  const now = useClock();
  const said = useStatusText(state);
  const placed = useMemo(
    () => placeMarks(state.turns, state.marks, state.fromStart),
    [state.turns, state.marks, state.fromStart],
  );
  const tails = state.liveTails;
  // Each tail is of the same turn.
  const tailTurn = tails[0]?.turnId ?? null;

  const turns: JSX.Element[] = [];
  let first = 0;
  for (const turn of state.turns) {
    const rows = rowsOf(turn.events);
    const end = first + 1 + rows.length;
    if (end > start) {
      const from = Math.max(0, start - first);
      turns.push(
        <li key={turn.id}>
          {turn.sessionStart && from === 0 && <p className="agent-session">{TEXTS.newSession}</p>}
          <TurnBlock
            turn={turn}
            rows={rows}
            from={from}
            name={member.name}
            now={now}
            tails={turn.id === tailTurn ? tails : NO_TAILS}
          />
          <Marks marks={placed.after.get(turn.id) ?? NO_MARKS} member={member} now={now} />
        </li>,
      );
    }
    first = end;
  }
  const more = start > 0 || (!state.fromStart && state.turns.length > 0);

  return (
    <div className="agent-history">
      {state.readError !== null && (
        <div className="notice notice-error agent-history-notice" role="alert">
          <span>
            The history could not be read:{" "}
            <span className="agent-untrusted" dir="auto">
              {firstChars(errorText(state.readError), ERROR_TEXT_LIMIT)}
            </span>
          </span>{" "}
          <button type="button" onClick={() => controller.refresh()}>
            Read again
          </button>
        </div>
      )}
      <p className="agent-sr-only" role="status">
        {said}
      </p>
      <section
        className="agent-history-scroll"
        ref={box}
        onScroll={onScroll}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus.
        tabIndex={0}
        aria-label={`History of ${member.name}`}
      >
        <div ref={content}>
          {more && (
            <div className="agent-history-older">
              <button
                type="button"
                aria-disabled={isLoading}
                onClick={() => {
                  // The button can go away: the focus stays in the history.
                  box.current?.focus({ preventScroll: true });
                  if (box.current !== null) place.current = placeOf(box.current);
                  setFollow(false);
                  void showOlder();
                }}
              >
                {isLoading ? TEXTS.loading : TEXTS.loadOlder}
              </button>
              {olderFailure !== null && (
                <p className="field-error" role="alert">
                  The older turns could not be read:{" "}
                  <span className="agent-untrusted" dir="auto">
                    {olderFailure}
                  </span>
                </p>
              )}
            </div>
          )}
          {state.turns.length === 0 && (
            <p className="muted agent-history-empty">
              {state.fromStart ? TEXTS.noTurns : state.readError === null && TEXTS.reading}
            </p>
          )}
          {!more && state.turns.length > 0 && (
            <>
              <p className="muted agent-history-start">{TEXTS.firstTurn}</p>
              <Marks marks={placed.before} member={member} now={now} />
            </>
          )}
          <WholeResults value={wholeRows}>
            <BlockToggle value={onToggle}>
              <ol className="agent-turns">{turns}</ol>
            </BlockToggle>
          </WholeResults>
          {tailTurn !== null && !state.turns.some((turn) => turn.id === tailTurn) && (
            <LiveTails name={member.name} tails={tails} />
          )}
        </div>
      </section>
      {!state.follow && (
        <button type="button" className="agent-history-jump" onClick={jump}>
          {TEXTS.jump}
          {state.unseen > 0 && ` (${state.unseen} new ${state.unseen === 1 ? "row" : "rows"})`}
        </button>
      )}
    </div>
  );
}

/**
 * The text of the polite status line. It changes only when a turn ends or a
 * new turn starts. A turn can write many rows in a second, and the live text
 * changes each 50 ms: a screen reader that says each of them says nothing
 * else.
 */
function useStatusText(state: HistoryState): string {
  const newest = state.turns.at(-1);
  const id = newest?.id ?? null;
  const ended = newest !== undefined && newest.endedAt !== null;
  const last = useRef<{ id: string | null; ended: boolean } | null>(null);
  const [said, setSaid] = useState("");
  useEffect(() => {
    const before = last.current;
    last.current = { id, ended };
    // The first page and an empty list say nothing.
    if (before === null || before.id === null || id === null) return;
    if (id !== before.id) {
      setSaid(ended ? TEXTS.turnEnded : TEXTS.turnStarted);
    } else if (ended && !before.ended) {
      setSaid(TEXTS.turnEnded);
    }
  }, [id, ended]);
  return said;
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
          <bdi key={index} className="agent-untrusted">
            {part.name}
          </bdi>
        ),
      )}
    </>
  );
}

const NO_MARKS: readonly RoomEventView[] = [];

/** The mark lines of a compaction, a restart or a control of the moderator. */
function Marks(props: {
  marks: readonly RoomEventView[];
  member: MemberView;
  now: Date;
}): JSX.Element {
  return (
    <>
      {props.marks.map((mark) => {
        const look = markLook(mark);
        return (
          <p
            key={mark.id}
            className={`agent-mark${look === "plain" ? "" : ` agent-mark-${look}`}`}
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

const NO_TAILS: readonly LiveTail[] = [];

/** The parts of the running turn that are not stored rows of the view yet. */
function LiveTails(props: { name: string; tails: readonly LiveTail[] }): JSX.Element {
  return (
    <>
      {props.tails.map((tail, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: a part has no ID, and only the last one changes
        <LivePart key={index} name={props.name} tail={tail} />
      ))}
    </>
  );
}

/**
 * One part that the agent writes now, or that ended and whose row comes with
 * the next read. The text of the agent shows with no Markdown until then. The
 * thinking summary has the form of its row.
 */
function LivePart(props: { name: string; tail: LiveTail }): JSX.Element | null {
  const { kind, text, sealedAt, skipped, gap } = props.tail;
  const live = sealedAt === null;
  const name = (
    <bdi className="agent-message-sender agent-untrusted">{visibleText(props.name)}</bdi>
  );
  const note = (
    <>
      {skipped > 0 && (
        <p className="agent-missing">
          The first {skipped.toLocaleString("en-US")} characters of this live text do not show here.
          The whole text shows when the agent ends this part.
        </p>
      )}
      {gap && <p className="agent-missing">{TEXTS.liveGap}</p>}
    </>
  );
  if (kind === "thinking") {
    // No visible character: the store gets no row for it.
    if (skipped === 0 && !gap && !/\S/.test(text)) return null;
    return (
      <div className="agent-block agent-thinking agent-thinking-live" aria-live="off">
        <p className="agent-block-label">
          <span>
            {live ? (
              <>{name} is thinking</>
            ) : (
              <span className="agent-row-label">Thinking (summary)</span>
            )}
          </span>
        </p>
        {note}
        <ThinkingText text={text} live={live} />
      </div>
    );
  }
  return (
    <div className="agent-message agent-message-live" aria-live="off">
      <p className="agent-message-header">
        {name} {live && <span className="muted">is writing</span>}
      </p>
      {note}
      <div className="agent-message-body">
        <Markdown body={text} formatted={false} />
      </div>
    </div>
  );
}

/**
 * One turn: a line with the trigger, the state, the time and the usage, then
 * the input of the turn and its rows. `from` is the first unit of the turn that
 * shows: 0 is the head with the input, 1 is the first row.
 */
const TurnBlock = memo(function TurnBlock(props: {
  turn: TranscriptTurn;
  rows: readonly Row[];
  from: number;
  name: string;
  now: Date;
  tails: readonly LiveTail[];
}): JSX.Element {
  const { turn, rows, from } = props;
  const id = useId();
  const usage = usageText(turn);
  return (
    <article className="agent-turn" aria-labelledby={`${id}-title`}>
      <div data-unit={from === 0 ? headKey(turn.id) : undefined}>
        <h2 id={`${id}-title`} className="agent-turn-title">
          {triggerLabel(turn.trigger)}
          <span className="agent-turn-facts">
            {" · "}
            <span className={turn.state === "failed" ? "agent-turn-failed" : undefined}>
              {turnStateLabel(turn.state)}
            </span>
            {" · "}
            {clockTime(turn.startedAt, props.now)}
            {usage !== null && ` · ${usage}`}
          </span>
        </h2>
        {from > 0 && <p className="muted agent-turn-part">{TEXTS.partOfTurn}</p>}
        {from === 0 && turn.input.length > 0 && (
          <div className="agent-block agent-block-input">
            <TextBlock
              label={<span className="agent-row-label">Input of the turn</span>}
              name="the input of the turn"
              value={{ text: turn.input, missing: null }}
            />
          </div>
        )}
      </div>
      {rows.length === 0 && props.tails.length === 0 && turn.endedAt !== null && (
        <p className="muted agent-empty">No rows.</p>
      )}
      {rows.length > 0 && (
        // biome-ignore lint/a11y/noRedundantRoles: VoiceOver does not read a ul with list-style none as a list.
        <ul className="agent-rows" role="list">
          {rows.slice(Math.max(0, from - 1)).map((row) => (
            <li key={row.idx} data-unit={rowKey(turn.id, row)}>
              <RowItem row={row} turnId={turn.id} name={props.name} />
            </li>
          ))}
        </ul>
      )}
      <LiveTails name={props.name} tails={props.tails} />
    </article>
  );
});
