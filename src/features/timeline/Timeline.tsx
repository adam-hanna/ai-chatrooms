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
import type { DecisionDraft } from "../../bindings/DecisionDraft";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageKind } from "../../bindings/MessageKind";
import type { MessageView } from "../../bindings/MessageView";
import type { RoomEventView } from "../../bindings/RoomEventView";
import type { RoomState } from "../../bindings/RoomState";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { RoutingState } from "../../bindings/RoutingState";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { isRemoved } from "../../state/members";
import { Markdown, PlainBody } from "../markdown/Markdown";
import { PresetWarningBadge } from "../members/PresetWarningBadge";
import { memberWarning, type PresetWarning } from "../members/presetWarning";
import { BadgeHint } from "../room/TapHint";
import { CloseControls, ContinueControl, GateControls, Parts } from "./Controls";
import {
  activeModerator,
  allowedParts,
  announcement,
  controlSeq,
  decisionParts,
  eventMatches,
  eventParts,
  gateWaitText,
  isFiltered,
  KIND_LABELS,
  memberName,
  messageMatches,
  NO_FILTER,
  noticeParts,
  type Part,
  placeEvents,
  recipientNames,
  repliesOf,
  replySeqOf,
  type TimelineFilter,
  UNKNOWN_MEMBER,
  waitingCount,
  waitingCountText,
  waitsAtGate,
} from "./describe";
import { Filters, PhoneFilters } from "./Filters";
import "./timeline.css";
import "./timeline.phone.css";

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

/** The notice on a `capped` message (design-m2 5.5). */
export const CAPPED_TEXT =
  "Held by the depth cap: no agent got it. Continue on the room event delivers it.";

/** The text when the filters hide each message and each room event. */
export const FILTERED_EMPTY_TEXT = "No message or room event matches the filters.";

/** The header text of a message that the hub stored only (an `fyi`, PRD 7.2 rule 2). */
export const STORED_ONLY_TEXT = "stored only: no agent got it";

export const TIMELINE_ERROR_TEXT =
  "The timeline could not be shown. The messages show below as plain text.";

type TimelineProps = {
  messages: MessageView[];
  members: Record<string, MemberView>;
  /**
   * The timeline is on the screen. `false`: the room shows the view "Agents",
   * and the timeline keeps the place of the reader. Default `true`.
   */
  active?: boolean;
  /** Reads the page before the first message (design 8.4). Rejects with a `CoreError`. */
  onLoadOlder?: () => Promise<void>;
  /** `true` when the core has messages before the first one in `messages`. */
  hasOlder?: boolean;
  /** The room events of the room, in `id` order (design-m2 11.3). */
  events: RoomEventView[];
  room: RoomSummary;
  /** Route or dismiss a message that needs routing. Rejects with a `CoreError`. */
  onDecide: (seq: number, decision: DecisionDraft) => Promise<void>;
  /** Deliver a `capped` message. Rejects with a `CoreError`. */
  onContinue: (seq: number) => Promise<void>;
  /** Answer the open close proposal. Rejects with a `CoreError`. */
  onAnswerClose: (accept: boolean) => Promise<void>;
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
                {
                  members: this.props.members,
                  agents: [],
                  firstSeq: 0,
                  lastSeq: 0,
                  today: new Date().toDateString(),
                  replies: NO_REPLIES,
                  roomOpen: false,
                  roomState: this.props.room.state,
                  roomFullAuto: this.props.room.fullAuto,
                  moderator: null,
                },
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
 *
 * M2 (docs/design-m2.md, 11.4): the decision under a decided message;
 * "Needs routing" with Route and Dismiss for the human; the room events
 * inline after the message of their `atSeq`, with Continue on a depth-cap
 * event and Accept and Keep open on an open close proposal; and filters by
 * member and by kind. The filters are local state. The paging, the window
 * and the scroll rules apply to the messages that the filters show. A change
 * of the filters keeps the message at the top of the view when it still
 * shows, else the view goes to the end. A reply link to a message that the
 * filters hide clears the filters.
 */
function TimelineView(props: TimelineProps): JSX.Element {
  const { members, room } = props;
  const all = useMemo(() => inSeqOrder(props.messages), [props.messages]);
  const [filter, setFilter] = useState<TimelineFilter>(NO_FILTER);
  const moderatorMember = useMemo(() => activeModerator(members), [members]);
  const moderator = moderatorMember?.id ?? null;
  const messages = useMemo(
    () =>
      isFiltered(filter)
        ? all.filter((message) => messageMatches(message, filter, moderator))
        : all,
    [all, filter, moderator],
  );
  const replies = useMemo(() => repliesOf(all), [all]);
  const states = useMemo(
    () => new Map(all.map((message) => [message.seq, message.routingState])),
    [all],
  );
  // The agents that a redirect can name: each active agent, also the
  // moderator (design-m5 5.3). The sender is left out per row.
  const agents = useMemo(
    () => Object.values(members).filter((member) => member.kind === "agent" && !isRemoved(member)),
    [members],
  );
  const scroller = useRef<HTMLElement>(null);

  // `null`: show the last PAGE_SIZE messages. A seq: show from that message.
  const [windowStart, setWindowStart] = useState<number | null>(null);
  const firstIndex =
    windowStart === null
      ? Math.max(0, messages.length - PAGE_SIZE)
      : firstIndexAtOrAfter(messages, windowStart);
  const shown = useMemo(() => messages.slice(firstIndex), [messages, firstIndex]);
  const lastSeq = messages.at(-1)?.seq ?? 0;
  const shownEvents = useMemo(
    () =>
      isFiltered(filter)
        ? props.events.filter((event) => {
            if (eventMatches(event, filter)) {
              return true;
            }
            // An event with a control shows when its message shows.
            const seq = controlSeq(event.kind);
            return seq !== null && messages[firstIndexAtOrAfter(messages, seq)]?.seq === seq;
          })
        : props.events,
    [props.events, filter, messages],
  );

  // The scroll state. Refs, because the scroll handler and the layout effect
  // read them between renders.
  const stick = useRef(true);
  const anchor = useRef<Anchor | null>(null);
  const keepAnchor = useRef(false);
  const jumpTo = useRef<number | null>(null);
  const focusList = useRef(false);
  // A change of the filters: when the message of the view no longer shows, go to the end.
  const filterChanged = useRef(false);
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
  // While the room shows the view "Agents", nobody sees a new message: the
  // timeline does not go to its end then, and the message stays "new"
  // (docs/design-agent-view.md, section 3.1).
  const active = props.active !== false;
  const activeRef = useRef(active);
  const seenRef = useRef(seenSeq);
  useLayoutEffect(() => {
    activeRef.current = active;
    seenRef.current = seenSeq;
  }, [active, seenSeq]);
  const canFollow = useCallback(
    () => stick.current && (activeRef.current || lastSeqRef.current <= seenRef.current),
    [],
  );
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
    if (bottom && activeRef.current) {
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
  // biome-ignore lint/correctness/useExhaustiveDependencies: run also after a row gets its Markdown, and when the timeline shows again.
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
    } else if ((sentByHuman && active) || (canFollow() && !keepAnchor.current)) {
      element.scrollTop = element.scrollHeight;
    } else if (anchor.current !== null && !restoreAnchor(element, anchor.current)) {
      // The message of the view left `messages`. After a change of the
      // filters, go to the end. Else a resync dropped the older part: show
      // the oldest message that is left.
      element.scrollTop = filterChanged.current ? element.scrollHeight : 0;
    }
    keepAnchor.current = false;
    filterChanged.current = false;
    if (focusList.current) {
      focusList.current = false;
      element.focus({ preventScroll: true });
    }
    stick.current = isAtBottom(element);
    anchor.current = findAnchor(element);
    setAtBottom(stick.current);
    if (stick.current && active) {
      setSeenSeq(lastSeqRef.current);
    }
  }, [shown, members, seen, shownEvents, room.closeProposal, room.state, active, canFollow]);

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
      if (canFollow()) {
        element.scrollTop = element.scrollHeight;
      }
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [canFollow]);

  // The live region: new messages from others, and new failed deliveries.
  // The filters do not change what it says.
  const previous = useRef(all);
  const [news, setNews] = useState("");
  useEffect(() => {
    const text = announcement(previous.current, all, members);
    previous.current = all;
    if (text !== null) {
      setNews(text);
    }
  }, [all, members]);

  const changeFilter = useCallback((next: TimelineFilter) => {
    filterChanged.current = true;
    setFilter(next);
  }, []);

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

  const filterRef = useRef(filter);
  filterRef.current = filter;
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
    // The filters hide the message: clear them, so that it shows.
    if (isFiltered(filterRef.current)) {
      setFilter(NO_FILTER);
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

  // M5 (design-m5 15.3): the count of messages that wait for a decision, and
  // its jump to the oldest one. The count comes from the core. While the
  // cache holds fewer waiting messages than the count and the room has older
  // pages, the jump reads the older pages first; a read that brings no older
  // message ends the reads. Then it goes to the oldest waiting message of the
  // cache.
  const waiting = waitingCount(room);
  // The first cached seq at the last read of an older page of the seek, or
  // `null` when no seek runs.
  const seekFrom = useRef<number | null>(null);
  const firstCached = all[0]?.seq ?? null;
  const cachedWaiting = useMemo(
    () => all.filter((message) => waitsAtGate(message, members)),
    [all, members],
  );
  const oldestWaiting = cachedWaiting[0]?.seq ?? null;
  const missing = cachedWaiting.length < waiting;
  const canReadOlder = props.hasOlder === true && onLoadOlder !== undefined;
  const toWaiting = useCallback(() => {
    if (loadingOlder) {
      return;
    }
    if (missing && canReadOlder) {
      seekFrom.current = firstCached ?? Number.POSITIVE_INFINITY;
      void loadOlder();
    } else if (oldestWaiting !== null) {
      seekFrom.current = null;
      jump(oldestWaiting);
    }
  }, [loadingOlder, missing, canReadOlder, oldestWaiting, firstCached, jump, loadOlder]);
  useEffect(() => {
    const from = seekFrom.current;
    if (from === null || loadingOlder) {
      return;
    }
    const progress = firstCached !== null && firstCached < from;
    if (missing && canReadOlder && olderError === null && progress) {
      seekFrom.current = firstCached;
      void loadOlder();
      return;
    }
    seekFrom.current = null;
    if (oldestWaiting !== null) {
      jump(oldestWaiting);
    }
  }, [
    missing,
    loadingOlder,
    canReadOlder,
    olderError,
    firstCached,
    oldestWaiting,
    jump,
    loadOlder,
  ]);

  // The calls of the rows through refs, so that a new function object of
  // the parent does not render each row again.
  const calls = useRef(props);
  calls.current = props;
  const onDecide = useCallback(
    (seq: number, decision: DecisionDraft) => calls.current.onDecide(seq, decision),
    [],
  );
  const onContinue = useCallback((seq: number) => calls.current.onContinue(seq), []);
  const onAnswerClose = useCallback((accept: boolean) => calls.current.onAnswerClose(accept), []);

  // The day of the render: a row of an earlier day shows its date.
  const today = new Date().toDateString();
  const context: RowContext = {
    members,
    agents,
    // The reply links use the whole cache: a link to a message that the
    // filters hide clears the filters.
    firstSeq: all[0]?.seq ?? 1,
    lastSeq: all.at(-1)?.seq ?? 0,
    today,
    replies,
    roomOpen: room.state !== "closed",
    roomState: room.state,
    roomFullAuto: room.fullAuto,
    moderator: moderatorMember,
  };
  // An event before the first shown message shows at the top when it comes
  // after the message before the window (or at the start of the cache).
  const before = messages[firstIndex - 1]?.seq ?? (all[0]?.seq ?? 1) - 1;
  const placed = placeEvents(
    shownEvents,
    shown.map((message) => message.seq),
    before,
  );
  const eventItem = (event: RoomEventView) => (
    <EventItem
      key={`event-${event.id}`}
      event={event}
      members={members}
      today={today}
      capped={
        event.kind.type === "depth_capped" &&
        states.get(event.kind.seq) === "capped" &&
        room.state !== "closed"
      }
      proposalOpen={
        event.kind.type === "close_proposed" &&
        room.closeProposal === event.kind.seq &&
        room.state !== "closed"
      }
      onContinue={onContinue}
      onAnswerClose={onAnswerClose}
    />
  );
  const tailStart = shown.length - FORMATTED_TAIL;
  const rows = [
    ...placed.top.map(eventItem),
    ...shown.flatMap((message, index) => [
      <TimelineRow
        key={message.seq}
        row={rowOf(
          message,
          context,
          // A row parses its Markdown in the tail, near the view, or once it had it.
          index >= tailStart || seen.has(message.seq),
        )}
        onJump={jump}
        onDecide={onDecide}
      />,
      ...(placed.after.get(message.seq) ?? []).map(eventItem),
    ]),
  ];

  return (
    <div className="timeline">
      {waiting > 0 && (
        <div className="timeline-head">
          <button type="button" className="timeline-waiting" onClick={toWaiting}>
            {waitingCountText(waiting)}
          </button>
        </div>
      )}
      {platform.form === "phone" ? (
        <PhoneFilters members={members} filter={filter} onChange={changeFilter} />
      ) : (
        <Filters members={members} filter={filter} onChange={changeFilter} />
      )}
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
        {rows.length === 0 ? (
          <p className="timeline-empty muted">
            {isFiltered(filter)
              ? FILTERED_EMPTY_TEXT
              : "No messages yet. Write a message below and name an agent with @."}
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
  /** The decision line, or `null` when the message has no decision or an `allow`. */
  decision: DecisionRow | null;
  /** An `allow`: "Allowed by {name}." in the header (design-m5 15.4), else `null`. */
  allowed: readonly Part[] | null;
  /** A decision notice (kind `decision`): its line "{from} to {to}: decision on #{seq}". */
  notice: readonly Part[] | null;
  /** The message waits at the gate: who decides it now, or `null` when it does not wait. */
  needs: "moderator" | "human" | null;
  /** The line of a message that waits (design-m5 15.4), or `null`. */
  waitText: string | null;
  /** The message of a row that the human can decide now (it waits, and the room is not closed), else `null`. */
  decidable: MessageView | null;
  /** The members that a redirect can name: each active agent but the sender. */
  targets: readonly MemberView[];
  /** The message names an active agent: "Deliver" works. */
  canDeliver: boolean;
};

/** The decision line under a message. */
type DecisionRow = {
  parts: readonly Part[];
  /** The note of a route or the reason of a dismiss: Markdown (design 8.5). */
  note: string | null;
  /** The seq of the reply that answered the message, when the cache has it. */
  replySeq: number | null;
};

/** The facts of the room that each row reads. */
type RowContext = {
  members: Record<string, MemberView>;
  /** Each active agent of the room, also the moderator. */
  agents: readonly MemberView[];
  /** The first and the last seq of the cache (all messages, not only the filtered ones). */
  firstSeq: number;
  lastSeq: number;
  today: string;
  replies: ReadonlyMap<string, number>;
  /** The room is not closed: a closed room refuses each decision. */
  roomOpen: boolean;
  roomState: RoomState;
  /** The room switch "Full auto for every agent" (#500): the badge of each agent. */
  roomFullAuto: boolean;
  /** The active moderator, for the line of a message that waits. */
  moderator: MemberView | null;
};

const NO_REPLIES: ReadonlyMap<string, number> = new Map();
const NO_TARGETS: readonly MemberView[] = [];

function rowOf(message: MessageView, context: RowContext, formatted: boolean): Row {
  const { members, firstSeq, lastSeq, today } = context;
  const sender = members[message.from];
  const needs = waitsAtGate(message, members)
    ? message.routingState === "needs_routing"
      ? "moderator"
      : "human"
    : null;
  const decidable = needs !== null && context.roomOpen;
  const replySeq = replySeqOf(context.replies, message.seq, message.decision);
  const allowed = message.decision?.action === "allow";
  // The agents that a redirect can name, and the recipients that "Deliver"
  // delivers to: each active agent but the sender (design-m5 5.3 and 5.6).
  const targets = decidable
    ? context.agents.filter((agent) => agent.id !== message.from)
    : NO_TARGETS;
  return {
    seq: message.seq,
    senderName: sender?.name ?? UNKNOWN_MEMBER,
    senderRole: sender?.role ?? "",
    own: sender?.kind === "human",
    removed: sender !== undefined && isRemoved(sender),
    // The one rule of the app (design 8.4, "The safety badge"): it fails
    // closed, so an agent with no preset or an unknown preset shows "Safety
    // unknown". A sender that the members do not hold shows no badge.
    warning: sender === undefined ? null : memberWarning(sender, context.roomFullAuto),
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
    decision:
      message.decision === null || allowed
        ? null
        : {
            parts: decisionParts(message.decision, members, replySeq, message.to),
            note: message.decision.action === "reply" ? null : message.decision.note,
            replySeq:
              replySeq !== null && replySeq >= firstSeq && replySeq <= lastSeq ? replySeq : null,
          },
    allowed: message.decision !== null && allowed ? allowedParts(message.decision, members) : null,
    notice: message.kind === "decision" ? noticeParts(message, members) : null,
    needs,
    waitText:
      needs === null
        ? null
        : gateWaitText(needs, context.moderator, context.roomState, (millis) =>
            timeText(millis, today),
          ),
    decidable: decidable ? message : null,
    targets,
    canDeliver: targets.some((agent) => message.to.includes(agent.id)),
  };
}

type RowProps = {
  row: Row;
  onJump: (seq: number) => void;
  onDecide: (seq: number, decision: DecisionDraft) => Promise<void>;
};

function sameRow(a: RowProps, b: RowProps): boolean {
  if (a.onJump !== b.onJump || a.onDecide !== b.onDecide) {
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
    sameList(x.failed, y.failed) &&
    sameDecision(x.decision, y.decision) &&
    sameParts(x.allowed, y.allowed) &&
    sameParts(x.notice, y.notice) &&
    x.needs === y.needs &&
    x.waitText === y.waitText &&
    x.decidable === y.decidable &&
    sameMembers(x.targets, y.targets) &&
    x.canDeliver === y.canDeliver
  );
}

function sameParts(a: readonly Part[] | null, b: readonly Part[] | null): boolean {
  if (a === null || b === null) {
    return a === b;
  }
  return (
    a.length === b.length &&
    a.every((part, index) => {
      const other = b[index];
      return typeof part === "string" || typeof other === "string"
        ? part === other
        : part.name === other?.name;
    })
  );
}

function sameMembers(a: readonly MemberView[], b: readonly MemberView[]): boolean {
  return (
    a.length === b.length &&
    a.every((item, index) => item.id === b[index]?.id && item.name === b[index]?.name)
  );
}

function sameDecision(a: DecisionRow | null, b: DecisionRow | null): boolean {
  if (a === null || b === null) {
    return a === b;
  }
  return a.note === b.note && a.replySeq === b.replySeq && sameParts(a.parts, b.parts);
}

function sameList(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((item, index) => item === b[index]);
}

const TimelineRow = memo(function TimelineRow(props: RowProps): JSX.Element {
  const { row, onJump, onDecide } = props;
  const article = useRef<HTMLElement>(null);
  const classes = ["timeline-message", `timeline-message-${row.kind}`];
  if (row.kind === "fyi") {
    classes.push("muted");
  }
  if (row.own) {
    classes.push("timeline-message-own");
  }
  const replyTo = row.replyTo;
  const decidable = row.decidable;
  // The actions go away for a reason that is not a click of the human, for
  // example the moderator decided while a form of the human was open. When
  // the focus was in them, it fell to the page: put it on this message.
  const open = decidable !== null;
  const wasOpen = useRef(open);
  useLayoutEffect(() => {
    const closed = wasOpen.current && !open;
    wasOpen.current = open;
    const active = document.activeElement;
    if (closed && (active === null || active === document.body)) {
      article.current?.focus();
    }
  }, [open]);
  if (row.notice !== null) {
    return <NoticeRow row={row} notice={row.notice} onJump={onJump} />;
  }
  return (
    <li className="timeline-item" data-seq={row.seq}>
      <article
        ref={article}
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
        {row.decision !== null && (
          <DecisionLine decision={row.decision} formatted={row.formatted} onJump={onJump} />
        )}
        {row.waitText !== null && (
          <div className="timeline-needs">
            <p className="timeline-notice">{row.waitText}</p>
            {decidable !== null && (
              <GateControls
                message={decidable}
                targets={[...row.targets]}
                canDeliver={row.canDeliver}
                onDecide={(decision) => onDecide(decidable.seq, decision)}
                // The controls go away: keep the focus on this message.
                onDone={() => article.current?.focus()}
              />
            )}
          </div>
        )}
        {row.routingState === "capped" && <p className="timeline-notice">{CAPPED_TEXT}</p>}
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

/**
 * A decision notice (kind `decision`, design-m5 15.4): a muted compact row
 * with the line "{from} to {to}: decision on #{seq}", the body and "Go to
 * #{seq}". The body comes from the hub, with the reason of the decider in
 * it: it has the rules of each body (design 8.5).
 */
function NoticeRow(props: {
  row: Row;
  notice: readonly Part[];
  onJump: (seq: number) => void;
}): JSX.Element {
  const { row, onJump } = props;
  const replyTo = row.replyTo;
  return (
    <li className="timeline-item" data-seq={row.seq}>
      <article
        className="timeline-message timeline-message-decision timeline-notice-row muted"
        tabIndex={-1}
        aria-label={`Message #${row.seq} from ${row.senderName}`}
      >
        <p className="timeline-notice-line">
          <span className="timeline-seq">#{row.seq}</span> <Parts parts={props.notice} />{" "}
          <Time millis={row.createdAt} today={row.today} />
        </p>
        <div className="timeline-body">
          <Markdown body={row.body} formatted={row.formatted} />
        </div>
        {replyTo !== null && row.replyLoaded && (
          <p className="timeline-reply">
            <button type="button" className="timeline-link" onClick={() => onJump(replyTo)}>
              Go to #{replyTo}
            </button>
          </p>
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
}

/**
 * The decision under a message (PRD 11.2): "lead routed this to reviewer",
 * then the note as Markdown. The note is untrusted text, so it has the rules
 * of a body (design 8.5) and its own box.
 */
function DecisionLine(props: {
  decision: DecisionRow;
  /** As the body: a row out of view shows the plain text of the note. */
  formatted: boolean;
  onJump: (seq: number) => void;
}): JSX.Element {
  const { decision, onJump } = props;
  const replySeq = decision.replySeq;
  return (
    <div className="timeline-decision">
      <p className="timeline-decision-line">
        <Parts parts={decision.parts} />
        {decision.note !== null ? ":" : "."}
        {replySeq !== null && (
          <>
            {" "}
            <button type="button" className="timeline-link" onClick={() => onJump(replySeq)}>
              Go to #{replySeq}
            </button>
          </>
        )}
      </p>
      {decision.note !== null && (
        <div className="timeline-decision-note">
          <Markdown body={decision.note} formatted={props.formatted} />
        </div>
      )}
    </div>
  );
}

/**
 * A room event (PRD 11.2, design-m2 3.4): one line of the app, after the
 * message of its `atSeq`. It is not a message: it has no seq and no sender.
 */
function EventItem(props: {
  event: RoomEventView;
  members: Record<string, MemberView>;
  today: string;
  /** A `depth_capped` event whose message is still `capped`: Continue shows. */
  capped: boolean;
  /** A `close_proposed` event whose proposal is open: Accept and Keep open show. */
  proposalOpen: boolean;
  onContinue: (seq: number) => Promise<void>;
  onAnswerClose: (accept: boolean) => Promise<void>;
}): JSX.Element {
  const { event, members } = props;
  const parts = eventParts(event.kind, members, (millis) => timeText(millis, props.today));
  const kind = event.kind;
  const box = useRef<HTMLDivElement>(null);
  // The controls go away after a call: keep the focus on this event.
  const focusEvent = () => box.current?.focus();
  return (
    <li className="timeline-item timeline-event-item" data-event-id={event.id}>
      <div ref={box} className={`timeline-event timeline-event-${kind.type}`} tabIndex={-1}>
        <p className="timeline-event-line">
          <Parts parts={parts} /> <Time millis={event.createdAt} today={props.today} />
        </p>
        {kind.type === "depth_capped" && props.capped && (
          <ContinueControl seq={kind.seq} onContinue={props.onContinue} onDone={focusEvent} />
        )}
        {kind.type === "close_proposed" && props.proposalOpen && (
          <CloseControls onAnswerClose={props.onAnswerClose} onDone={focusEvent} />
        )}
      </div>
    </li>
  );
}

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
      {row.warning !== null &&
        (platform.form === "phone" ? (
          <BadgeHint warning={row.warning} />
        ) : (
          <PresetWarningBadge warning={row.warning} />
        ))}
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
      {row.allowed !== null && (
        <span className="timeline-allowed">
          <Parts parts={row.allowed} />
        </span>
      )}
    </header>
  );
}

const TIME = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const DATE_TIME = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

/** A time of the core as text: the time today, else the date and the time. */
function timeText(millis: number, today: string): string {
  const date = new Date(millis);
  if (Number.isNaN(date.getTime())) {
    return "a later time";
  }
  return (today === date.toDateString() ? TIME : DATE_TIME).format(date);
}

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
