import {
  Component,
  Fragment,
  type JSX,
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageKind } from "../../bindings/MessageKind";
import type { MessageView } from "../../bindings/MessageView";
import type { RoutingState } from "../../bindings/RoutingState";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { isRemoved } from "../../state/members";
import { Markdown, PlainBody } from "../markdown/Markdown";
import { PresetWarningBadge } from "../members/PresetWarningBadge";
import { type PresetWarning, presetWarning } from "../members/presetWarning";
import { announcement, KIND_LABELS, memberName, recipientNames, UNKNOWN_MEMBER } from "./describe";
import "./timeline.css";

/** The count of messages that the timeline shows at first, and adds for each "Show older". */
export const PAGE_SIZE = 200;

/**
 * The last rows when the timeline opens, and each newer row, show their body
 * as Markdown. Each other row shows its plain text until it comes near the
 * view (or a reply link goes to it). Thus a page of 200 large bodies costs the
 * parse of a few, not of 200.
 */
export const FORMATTED_TAIL = 6;

/** The view is at the end when less than this many pixels are below it. */
const BOTTOM_SLACK = 24;

/** The view is at the top when less than this many pixels are above it. */
const TOP_SLACK = 4;

/** The space above a message that the reply link goes to. */
const JUMP_MARGIN = 8;

export const NEEDS_ROUTING_TEXT = "Nobody was named. No agent got this message.";

/** The header text of a message that the hub stored only (an `fyi`, PRD 7.2 rule 2). */
export const STORED_ONLY_TEXT = "stored only: no agent got it";

export const TIMELINE_ERROR_TEXT =
  "The timeline could not be shown. The messages show below as plain text.";

type TimelineProps = {
  messages: MessageView[];
  members: Record<string, MemberView>;
  /** Reads the page before the first message (design 8.4). Rejects with a `CoreError`. */
  onLoadOlder?: () => Promise<void>;
  /** `true` when the core has messages before the first one in `messages`. */
  hasOlder?: boolean;
};

/**
 * The room timeline (PRD 11.2), in an error boundary. Each body has its own
 * boundary (`Markdown`). This one is the last line: if the timeline itself
 * fails, the messages show as plain text and the rest of the room stays.
 */
export function Timeline(props: TimelineProps): JSX.Element {
  return <TimelineBoundary {...props} />;
}

class TimelineBoundary extends Component<TimelineProps, { failed: boolean }> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override render(): JSX.Element {
    if (!this.state.failed) {
      return <TimelineView {...this.props} />;
    }
    return (
      <div className="timeline">
        {/* biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus (WCAG 2.1.1). */}
        <section className="timeline-scroll" aria-label="Messages" tabIndex={0}>
          <div className="notice notice-error" role="alert">
            <span>{TIMELINE_ERROR_TEXT}</span>{" "}
            <button type="button" onClick={() => this.setState({ failed: false })}>
              Show the timeline again
            </button>
          </div>
          <ol className="timeline-list">
            {this.props.messages.slice(-PAGE_SIZE).map((message) => {
              const row = rowOf(
                message,
                this.props.members,
                0,
                0,
                new Date().toDateString(),
                false,
              );
              return (
                <li key={message.seq} className="timeline-item" data-seq={message.seq}>
                  <article
                    className="timeline-message"
                    aria-label={`Message #${message.seq} from ${row.senderName}`}
                  >
                    <MessageHeader row={row} />
                    <div className="timeline-body">
                      <div className="md">
                        <PlainBody body={message.body} reason="error" />
                      </div>
                    </div>
                  </article>
                </li>
              );
            })}
          </ol>
        </section>
      </div>
    );
  }
}

/**
 * The room timeline (PRD 11.2).
 *
 * `messages` is in `seq` order with no gap. `members` holds each member of the
 * room by ID, also the human and a removed member. `from`, `to` and
 * `failedFor` of a message are member IDs.
 *
 * Layout (design 8.4): the root element fills the slot of `RoomView`, and the
 * list element in it scrolls. The view stays at the end when a message
 * arrives, unless the human scrolled up. When the human sends a message, the
 * view goes to the end. A change above the view (more older messages, or a
 * longer message) keeps the message at the top of the view in its place.
 *
 * Speed: the timeline shows the last `PAGE_SIZE` messages, and "Show older
 * messages" adds `PAGE_SIZE` more. When each cached message shows and the
 * core has older ones (`hasOlder`), "Load older messages" calls
 * `onLoadOlder`. After a resync, `messages` can lose its older part: the view
 * stays on the same message when it is still there, else it goes to the
 * oldest message that is left. Each row is `memo`, and the Markdown of a
 * body is parsed again only when the body changes. Thus a new message or a
 * change of a member renders only the rows that change.
 */
function TimelineView(props: TimelineProps): JSX.Element {
  const { members } = props;
  const messages = useMemo(() => inSeqOrder(props.messages), [props.messages]);
  const scroller = useRef<HTMLElement>(null);

  // `null`: show the last PAGE_SIZE messages. A seq: show from that message.
  const [windowStart, setWindowStart] = useState<number | null>(null);
  const firstIndex =
    windowStart === null
      ? Math.max(0, messages.length - PAGE_SIZE)
      : firstIndexAtOrAfter(messages, windowStart);
  const shown = useMemo(() => messages.slice(firstIndex), [messages, firstIndex]);
  const lastSeq = messages.at(-1)?.seq ?? 0;

  // The scroll state. Refs, because the scroll handler and the layout effect
  // read them between renders.
  const stick = useRef(true);
  const anchor = useRef<Anchor | null>(null);
  const keepAnchor = useRef(false);
  const jumpTo = useRef<number | null>(null);
  const focusList = useRef(false);
  const renderedLast = useRef(lastSeq);
  const lastSeqRef = useRef(lastSeq);
  useLayoutEffect(() => {
    lastSeqRef.current = lastSeq;
  }, [lastSeq]);

  const [atBottom, setAtBottom] = useState(true);
  // The rows that came near the view. They show their body as Markdown.
  const [seen, setSeen] = useState<ReadonlySet<number>>(() => new Set());
  const observer = useRef<IntersectionObserver | null>(null);
  const observed = useRef(new Set<Element>());
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [olderError, setOlderError] = useState<string | null>(null);
  // The load of the older page when the view reaches the top. A ref, so that
  // the scroll handler reads the newest values. An error stops it until the
  // human uses the button.
  const autoLoad = useRef<() => void>(() => undefined);
  const [seenSeq, setSeenSeq] = useState(lastSeq);
  const unseen = atBottom ? 0 : countOwnedByOthersAfter(messages, seenSeq, members);

  const onScroll = useCallback(() => {
    const element = scroller.current;
    if (element === null) {
      return;
    }
    const bottom = isAtBottom(element);
    // At the top of the cache, read the older page of the core (design 8.4).
    if (element.scrollTop <= TOP_SLACK) {
      autoLoad.current();
    }
    stick.current = bottom;
    anchor.current = findAnchor(element);
    setAtBottom(bottom);
    if (bottom) {
      setSeenSeq(lastSeqRef.current);
    }
  }, []);

  // While the human reads older messages, the window does not move. At the
  // end, the window goes back to the last PAGE_SIZE messages when it has
  // grown to twice that size, so that a long session keeps a short list.
  useEffect(() => {
    if (!atBottom && windowStart === null && shown[0] !== undefined) {
      setWindowStart(shown[0].seq);
    } else if (atBottom && windowStart !== null && shown.length > 2 * PAGE_SIZE) {
      keepAnchor.current = false;
      setWindowStart(null);
    }
  }, [atBottom, windowStart, shown]);

  // `seen` changes the height of rows (Markdown in place of plain text): keep the view.
  // biome-ignore lint/correctness/useExhaustiveDependencies: run also after a row gets its Markdown.
  useLayoutEffect(() => {
    const element = scroller.current;
    if (element === null) {
      return;
    }
    const newest = shown.at(-1);
    const sentByHuman =
      newest !== undefined &&
      newest.seq > renderedLast.current &&
      members[newest.from]?.kind === "human";
    renderedLast.current = newest?.seq ?? 0;

    const target = jumpTo.current;
    jumpTo.current = null;
    const targetElement = target === null ? null : messageElement(element, target);
    if (targetElement !== null) {
      scrollToMessage(element, targetElement);
      targetElement.focus({ preventScroll: true });
    } else if (sentByHuman || (stick.current && !keepAnchor.current)) {
      element.scrollTop = element.scrollHeight;
    } else if (anchor.current !== null && !restoreAnchor(element, anchor.current)) {
      // The message of the view left `messages` (a resync dropped the older
      // part): show the oldest message that is left.
      element.scrollTop = 0;
    }
    keepAnchor.current = false;
    if (focusList.current) {
      focusList.current = false;
      element.focus({ preventScroll: true });
    }
    stick.current = isAtBottom(element);
    anchor.current = findAnchor(element);
    setAtBottom(stick.current);
    if (stick.current) {
      setSeenSeq(lastSeqRef.current);
    }
  }, [shown, members, seen]);

  // Each row that comes near the view gets its Markdown (a margin of one view
  // above and below). jsdom has no IntersectionObserver: there only the last
  // rows and the rows of a reply link get it.
  useEffect(() => {
    const element = scroller.current;
    if (element === null || typeof IntersectionObserver === "undefined") {
      return;
    }
    const watch = new IntersectionObserver(
      (entries) => {
        const seqs = entries
          .filter((entry) => entry.isIntersecting && entry.target instanceof HTMLElement)
          .map((entry) =>
            Number(entry.target instanceof HTMLElement ? entry.target.dataset.seq : ""),
          )
          .filter((seq) => Number.isFinite(seq));
        if (seqs.length > 0) {
          setSeen((before) => withSeq(before, seqs));
        }
      },
      { root: element, rootMargin: "100% 0px" },
    );
    observer.current = watch;
    return () => {
      watch.disconnect();
      observer.current = null;
      observed.current = new Set();
    };
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: watch the rows again after each change of the shown rows.
  useEffect(() => {
    const element = scroller.current;
    const watch = observer.current;
    if (element === null || watch === null) {
      return;
    }
    const now = new Set<Element>(items(element));
    for (const item of now) {
      if (!observed.current.has(item)) {
        watch.observe(item);
      }
    }
    // A row that left the list is no longer watched.
    for (const item of observed.current) {
      if (!now.has(item)) {
        watch.unobserve(item);
      }
    }
    observed.current = now;
  }, [shown]);

  // The rows of the tail keep their Markdown when newer rows push them out of it.
  useEffect(() => {
    setSeen((before) =>
      withSeq(
        before,
        shown.slice(-FORMATTED_TAIL).map((message) => message.seq),
      ),
    );
  }, [shown]);

  // A change of the size of the list (the window, or the composer below)
  // keeps the end in view when the view was at the end.
  useEffect(() => {
    const element = scroller.current;
    if (element === null || typeof ResizeObserver === "undefined") {
      return;
    }
    const observer = new ResizeObserver(() => {
      if (stick.current) {
        element.scrollTop = element.scrollHeight;
      }
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  // The live region: new messages from others, and new failed deliveries.
  const previous = useRef(messages);
  const [news, setNews] = useState("");
  useEffect(() => {
    const text = announcement(previous.current, messages, members);
    previous.current = messages;
    if (text !== null) {
      setNews(text);
    }
  }, [messages, members]);

  const showOlder = useCallback(() => {
    const nextFirst = Math.max(0, firstIndex - PAGE_SIZE);
    const first = messages[nextFirst];
    if (first === undefined) {
      return;
    }
    keepAnchor.current = true;
    // The button goes away with the oldest message. Keep the focus in the list.
    focusList.current = nextFirst === 0;
    setWindowStart(first.seq);
  }, [firstIndex, messages]);

  const { onLoadOlder } = props;
  const loadOlder = useCallback(async () => {
    if (onLoadOlder === undefined) {
      return;
    }
    setLoadingOlder(true);
    setOlderError(null);
    try {
      await onLoadOlder();
      // Show each cached message, also the new older ones, and keep the view.
      keepAnchor.current = true;
      setWindowStart(0);
    } catch (reason) {
      setOlderError(errorText(toCoreError(reason)));
    } finally {
      setLoadingOlder(false);
    }
  }, [onLoadOlder]);

  const canLoadOlder =
    firstIndex === 0 && props.hasOlder === true && onLoadOlder !== undefined && !loadingOlder;
  useLayoutEffect(() => {
    autoLoad.current =
      canLoadOlder && olderError === null ? () => void loadOlder() : () => undefined;
  }, [canLoadOlder, olderError, loadOlder]);

  const jump = useCallback((seq: number) => {
    setSeen((before) => withSeq(before, [seq]));
    const element = scroller.current;
    const target = element === null ? null : messageElement(element, seq);
    if (element !== null && target !== null) {
      scrollToMessage(element, target);
      target.focus({ preventScroll: true });
      // The render for `seen` runs before the scroll event: keep the new place.
      stick.current = isAtBottom(element);
      anchor.current = findAnchor(element);
      return;
    }
    // The message is in the cache but not shown: show from it, then go to it.
    jumpTo.current = seq;
    setWindowStart((start) => (start === null ? seq : Math.min(start, seq)));
  }, []);

  const toEnd = useCallback(() => {
    const element = scroller.current;
    if (element !== null) {
      element.scrollTop = element.scrollHeight;
      element.focus({ preventScroll: true });
      onScroll();
    }
  }, [onScroll]);

  const firstSeq = messages[0]?.seq ?? 1;
  // The day of the render: a row of an earlier day shows its date.
  const today = new Date().toDateString();
  const tailStart = shown.length - FORMATTED_TAIL;
  const rows = shown.map((message, index) => (
    <TimelineRow
      key={message.seq}
      row={rowOf(
        message,
        members,
        firstSeq,
        lastSeq,
        today,
        // A row parses its Markdown in the tail, near the view, or once it had it.
        index >= tailStart || seen.has(message.seq),
      )}
      onJump={jump}
    />
  ));

  return (
    <div className="timeline">
      <section
        ref={scroller}
        className="timeline-scroll"
        aria-label="Messages"
        // biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus (WCAG 2.1.1).
        tabIndex={0}
        onScroll={onScroll}
      >
        {firstIndex > 0 && (
          <div className="timeline-older">
            <button type="button" onClick={showOlder}>
              Show older messages ({firstIndex} more)
            </button>
          </div>
        )}
        {firstIndex === 0 && props.hasOlder === true && onLoadOlder !== undefined && (
          <div className="timeline-older">
            <button type="button" onClick={() => void loadOlder()} disabled={loadingOlder}>
              {loadingOlder ? "Loading older messages…" : "Load older messages"}
            </button>
            {olderError !== null && (
              <p className="field-error" role="alert">
                {olderError}
              </p>
            )}
          </div>
        )}
        {messages.length === 0 ? (
          <p className="timeline-empty muted">
            No messages yet. Write a message below and name an agent with @.
          </p>
        ) : (
          <ol className="timeline-list">{rows}</ol>
        )}
      </section>
      {unseen > 0 && (
        <button type="button" className="timeline-new" onClick={toEnd}>
          {unseen === 1 ? "1 new message below" : `${unseen} new messages below`}
        </button>
      )}
      <div className="timeline-sr-only" role="status" aria-live="polite" aria-atomic="true">
        {news}
      </div>
    </div>
  );
}

/** What one row shows. Only plain values, so that `memo` can compare them. */
type Row = {
  seq: number;
  senderName: string;
  senderRole: string;
  own: boolean;
  removed: boolean;
  /** The safety badge of the sender (`presetWarning`, design 8.4). */
  warning: PresetWarning;
  kind: MessageKind;
  urgent: boolean;
  recipients: readonly string[];
  createdAt: number;
  today: string;
  /** Show the body as Markdown. A row out of view shows its plain text. */
  formatted: boolean;
  replyTo: number | null;
  replyLoaded: boolean;
  body: string;
  routingState: RoutingState;
  failed: readonly string[];
};

function rowOf(
  message: MessageView,
  members: Record<string, MemberView>,
  firstSeq: number,
  lastSeq: number,
  today: string,
  formatted: boolean,
): Row {
  const sender = members[message.from];
  return {
    seq: message.seq,
    senderName: sender?.name ?? UNKNOWN_MEMBER,
    senderRole: sender?.role ?? "",
    own: sender?.kind === "human",
    removed: sender !== undefined && isRemoved(sender),
    // The one rule of the app (design 8.4, "The safety badge"): it fails
    // closed, so an agent with no preset or an unknown preset shows "Safety
    // unknown". A sender that the members do not hold shows no badge.
    warning: sender === undefined ? null : presetWarning(sender.permissionPreset, sender.kind),
    kind: message.kind,
    urgent: message.urgent,
    recipients: recipientNames(message, members),
    createdAt: message.createdAt,
    today,
    formatted,
    replyTo: message.replyTo,
    replyLoaded:
      message.replyTo !== null && message.replyTo >= firstSeq && message.replyTo <= lastSeq,
    body: message.body,
    routingState: message.routingState,
    failed: message.failedFor.map((id) => memberName(members, id)),
  };
}

function sameRow(a: { row: Row; onJump: unknown }, b: { row: Row; onJump: unknown }): boolean {
  if (a.onJump !== b.onJump) {
    return false;
  }
  const x = a.row;
  const y = b.row;
  return (
    x.seq === y.seq &&
    x.senderName === y.senderName &&
    x.senderRole === y.senderRole &&
    x.own === y.own &&
    x.removed === y.removed &&
    x.warning === y.warning &&
    x.kind === y.kind &&
    x.urgent === y.urgent &&
    sameList(x.recipients, y.recipients) &&
    x.createdAt === y.createdAt &&
    x.today === y.today &&
    x.formatted === y.formatted &&
    x.replyTo === y.replyTo &&
    x.replyLoaded === y.replyLoaded &&
    x.body === y.body &&
    x.routingState === y.routingState &&
    sameList(x.failed, y.failed)
  );
}

function sameList(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((item, index) => item === b[index]);
}

const TimelineRow = memo(function TimelineRow(props: {
  row: Row;
  onJump: (seq: number) => void;
}): JSX.Element {
  const { row, onJump } = props;
  const classes = ["timeline-message", `timeline-message-${row.kind}`];
  if (row.kind === "fyi") {
    classes.push("muted");
  }
  if (row.own) {
    classes.push("timeline-message-own");
  }
  const replyTo = row.replyTo;
  return (
    <li className="timeline-item" data-seq={row.seq}>
      <article
        className={classes.join(" ")}
        tabIndex={-1}
        aria-label={`Message #${row.seq} from ${row.senderName}`}
      >
        <MessageHeader row={row} />
        {replyTo !== null && (
          <p className="timeline-reply">
            {row.replyLoaded ? (
              <button type="button" className="timeline-link" onClick={() => onJump(replyTo)}>
                In reply to #{replyTo}
              </button>
            ) : (
              <>In reply to #{replyTo} (not loaded)</>
            )}
          </p>
        )}
        <div className="timeline-body">
          <Markdown body={row.body} formatted={row.formatted} />
        </div>
        {row.routingState === "needs_routing" && (
          <p className="timeline-notice">{NEEDS_ROUTING_TEXT}</p>
        )}
        {row.failed.map((name, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: the names can repeat ("unknown member").
          <p key={index} className="timeline-failed">
            not delivered to <bdi>{name}</bdi>
          </p>
        ))}
      </article>
    </li>
  );
}, sameRow);

/** The header of a message: each part comes from the core, none from the body. */
function MessageHeader(props: { row: Row }): JSX.Element {
  const { row } = props;
  return (
    <header className="timeline-header">
      <span className="timeline-seq">#{row.seq}</span>
      <bdi className="timeline-sender">{row.senderName}</bdi>
      {row.senderRole.length > 0 && <bdi className="timeline-role">{row.senderRole}</bdi>}
      {row.own && <span className="badge">You</span>}
      {row.removed && <span className="badge">Removed</span>}
      {row.warning !== null && <PresetWarningBadge warning={row.warning} />}
      <span className={`badge timeline-kind timeline-kind-${row.kind}`}>
        {KIND_LABELS[row.kind]}
      </span>
      {row.urgent && <span className="badge badge-warning">Urgent</span>}
      <span className="timeline-to">
        to{" "}
        {row.recipients.length === 0
          ? "no recipient"
          : row.recipients.map((name, index) => (
              // The names can repeat ("unknown member"), so the key is the place.
              // biome-ignore lint/suspicious/noArrayIndexKey: the list is fixed for one message.
              <Fragment key={index}>
                {index > 0 && ", "}
                <bdi>{name}</bdi>
              </Fragment>
            ))}
        {row.routingState === "stored_only" && ` (${STORED_ONLY_TEXT})`}
      </span>
      <Time millis={row.createdAt} today={row.today} />
    </header>
  );
}

const TIME = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const DATE_TIME = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

function Time(props: { millis: number; today: string }): JSX.Element | null {
  const date = new Date(props.millis);
  if (Number.isNaN(date.getTime())) {
    return null;
  }
  const today = props.today === date.toDateString();
  return (
    <time className="timeline-time" dateTime={date.toISOString()}>
      {(today ? TIME : DATE_TIME).format(date)}
    </time>
  );
}

/** `seqs` added to `before`, or `before` itself when it has each of them. */
function withSeq(before: ReadonlySet<number>, seqs: readonly number[]): ReadonlySet<number> {
  if (seqs.every((seq) => before.has(seq))) {
    return before;
  }
  const next = new Set(before);
  for (const seq of seqs) {
    next.add(seq);
  }
  return next;
}

/** The first message of the view, and its distance from the top of the view. */
type Anchor = { seq: number; offset: number };

function isAtBottom(element: HTMLElement): boolean {
  return element.scrollHeight - element.scrollTop - element.clientHeight <= BOTTOM_SLACK;
}

function items(element: HTMLElement): HTMLElement[] {
  return [...element.querySelectorAll<HTMLElement>(".timeline-item[data-seq]")];
}

function messageElement(element: HTMLElement, seq: number): HTMLElement | null {
  return element.querySelector<HTMLElement>(`.timeline-item[data-seq="${seq}"] > article`);
}

/** Finds the first row whose bottom is below the top of the view (a binary search). */
function findAnchor(element: HTMLElement): Anchor | null {
  const rows = items(element);
  const top = element.getBoundingClientRect().top;
  let low = 0;
  let high = rows.length - 1;
  let found: HTMLElement | null = null;
  while (low <= high) {
    const middle = (low + high) >> 1;
    const row = rows[middle];
    if (row === undefined) {
      break;
    }
    if (row.getBoundingClientRect().bottom > top) {
      found = row;
      high = middle - 1;
    } else {
      low = middle + 1;
    }
  }
  const seq = Number(found?.dataset.seq);
  if (found === null || !Number.isFinite(seq)) {
    return null;
  }
  return { seq, offset: found.getBoundingClientRect().top - top };
}

/** Puts the row of the anchor back at its place. `false` when the row is not in the list. */
function restoreAnchor(element: HTMLElement, anchor: Anchor): boolean {
  const row = element.querySelector<HTMLElement>(`.timeline-item[data-seq="${anchor.seq}"]`);
  if (row === null) {
    return false;
  }
  const offset = row.getBoundingClientRect().top - element.getBoundingClientRect().top;
  element.scrollTop += offset - anchor.offset;
  return true;
}

function scrollToMessage(element: HTMLElement, target: HTMLElement): void {
  const offset = target.getBoundingClientRect().top - element.getBoundingClientRect().top;
  element.scrollTop += offset - JUMP_MARGIN;
}

function inSeqOrder(messages: MessageView[]): MessageView[] {
  for (let index = 1; index < messages.length; index += 1) {
    const before = messages[index - 1];
    const current = messages[index];
    if (before !== undefined && current !== undefined && before.seq > current.seq) {
      return [...messages].sort((a, b) => a.seq - b.seq);
    }
  }
  return messages;
}

/** The index of the first message with a `seq` of at least `seq` (a binary search). */
function firstIndexAtOrAfter(messages: readonly MessageView[], seq: number): number {
  let low = 0;
  let high = messages.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if ((messages[middle]?.seq ?? Number.POSITIVE_INFINITY) < seq) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  return low;
}

/** The count of messages after `seq` that the human did not send. */
function countOwnedByOthersAfter(
  messages: readonly MessageView[],
  seq: number,
  members: Record<string, MemberView>,
): number {
  let count = 0;
  for (let index = firstIndexAtOrAfter(messages, seq + 1); index < messages.length; index += 1) {
    const message = messages[index];
    if (message !== undefined && members[message.from]?.kind !== "human") {
      count += 1;
    }
  }
  return count;
}
