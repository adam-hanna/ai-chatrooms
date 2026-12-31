import {
  type ChangeEvent,
  type JSX,
  type KeyboardEvent,
  type SyntheticEvent,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageDraft } from "../../bindings/MessageDraft";
import type { MessageKind } from "../../bindings/MessageKind";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { isRemoved } from "../../state/members";
import { ActionsOffNote, describedBy as joinIds, useActionsOff } from "../actionsOff/actionsOff";
import { textsOf } from "../markdown/pipeline";
import { useDraftOutcome } from "../markdown/runner";
import { Modal, usePageBusy } from "../roomSettings/Modal";
import { HeldSendsContext, type SendOutcome, useHeldSend } from "./heldSends";
import {
  ALL_MENTION,
  completeMention,
  likelyMeant,
  type MentionQuery,
  type Mentions,
  mentionAt,
  mentionsIn,
  suggestions,
} from "./mentions";
import "./composer.css";
import "./composer.phone.css";

/**
 * The kinds that the human can send. Only the app sends `system` (PRD 9),
 * and only the hub makes `decision` (docs/design-m5.md, section 15.5).
 */
export type HumanKind = Exclude<MessageKind, "system" | "decision">;

/** The label of each kind that the human can send, in the order of the list. */
export const HUMAN_KIND_LABELS: Record<HumanKind, string> = {
  message: "Message",
  task: "Task",
  question: "Question",
  result: "Result",
  fyi: "FYI",
};

const HUMAN_KINDS = Object.keys(HUMAN_KIND_LABELS).filter(isHumanKind);

function isHumanKind(value: string): value is HumanKind {
  return Object.hasOwn(HUMAN_KIND_LABELS, value);
}

/**
 * The text with `@name` at its start, or the same text when an `@name`
 * token of the agent is already in it.
 */
export function withMention(text: string, name: string): string {
  // A member name holds only `[a-z0-9-]`. Escape it all the same.
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const token = new RegExp(`(^|[^\\w@-])@${escaped}(?![a-z0-9-])`);
  if (token.test(text)) {
    return text;
  }
  const rest = text.replace(/^[ \t]+/, "");
  return rest.length === 0 ? `@${name} ` : `@${name} ${rest}`;
}

/** The most unknown names that the composer lists. */
const MAX_LISTED_UNKNOWN = 5;

/**
 * The time after which a send that has no answer stops to lock the composer.
 * The human can then change the text or send it again.
 */
export const SEND_TIME_LIMIT_MS = 30_000;

/** The phone: why Back waits while a message is sent (`usePageBusy`). */
export const PAGE_BUSY_SENDING = "Sending the message. Back works when it ends.";

/**
 * The time that the parse of the newest text can take before the "To" line
 * says "checking the names" (issue #441). Until then the composer shows the
 * names of the last text that has an outcome, so that a key press does not
 * change the text and the height of the composer. A parse usually takes a
 * few milliseconds, and the time limit of one parse is 200 ms.
 */
export const CHECKING_DELAY_MS = 300;

/**
 * The phone (phone issue 4.1; PR #609, points 4 and 9): the kinds of an
 * error after which the message can be in the room. `sent_while_locked`: the
 * phone sent it, then the app locked before the answer. `started_again`:
 * "Start again on this phone" ran while the send waited. The composer then
 * keeps no text to send again and shows the sentence as a status, not as an
 * error. The values are the error kinds of the phone Rust
 * (`mobile/src-tauri/src/lock.rs`, `phone.rs`).
 */
export const SENT_ANYWAY_KINDS: readonly string[] = ["sent_while_locked", "started_again"];

/**
 * The phone (issue #632): after `SEND_TIME_LIMIT_MS` the send goes on. The
 * client of the phone sends a change again after a break of the link, with
 * the same request ID, until its answer comes or for up to 5 minutes; the
 * computer posts it at most once. So the composer does not offer "Send
 * again": Send stays off until the answer, and Back works again.
 */
export const PHONE_SEND_WAIT_TEXT =
  "No answer yet. After a break of the connection, the phone sends the message again, and the computer posts it at most once. Send stays off until the computer answers. Back works: the send goes on, and if it fails, a notice names the room and the text comes back here.";

export const SEND_TIMEOUT_TEXT =
  "The core did not answer in 30 seconds. The message can be in the room or not. Look at the timeline. To send the same text again, click Send again.";

/**
 * The composer (PRD 4 F4, PRD 11.3).
 *
 * `members` holds each member of the room that is not removed, also the
 * human, in the order of the snapshot. The human can send to each other
 * member and to `@all`. The recipients are the `@names` in the text that the
 * timeline shows outside code (`mentions.ts`). The "To" line below the text
 * box always shows the recipients that a send gives. `@all` names each agent.
 * With a moderator in the room (an active agent with `isModerator`), a
 * message with no recipient goes to the moderator (PRD 7.2; design-m5
 * 15.5: the human is never gated). With no moderator, a message needs a recipient
 * (PRD 4 F4, the M1 rule). An `fyi` needs none: the hub stores it and gives
 * it to no agent (PRD 7.2 rule 2). A token that is not a member name
 * never blocks a send. It shows in the "To" line as not a recipient, with a
 * warning when it is probably a wrong spelling of a name.
 *
 * `onSend` gets `to` as member names (design 8.1), the kind, and
 * `replyTo: null`. It rejects with a `CoreError`: the message shows below the
 * text box, and the text stays. `disabled` is `true` when the room does not
 * take messages (a closed room; a paused room keeps them queued, PRD F7): the
 * human can still write, but cannot send. A send with no
 * answer after `SEND_TIME_LIMIT_MS` stops to lock the composer.
 *
 * Keys: Enter sends, Shift+Enter adds a line. Enter that ends an input method
 * composition does not send. When the list of names is open, the arrow keys
 * select a name, Enter or Tab puts it in the text, and Escape closes the list.
 * An Enter or a Send while the names of the text are not known yet waits for
 * them, and a change of the text, the kind or Urgent cancels it (issue #441).
 *
 * Layout (design 8.4): `RoomView` puts this component below the timeline, with
 * the height of its content. The text box has a maximum height and scrolls.
 *
 * M3, "Message this agent" (docs/design-m3.md, 13.4 and 13.5): each new
 * `mention.key` puts `@name` at the start of the text, when the text does
 * not name the agent yet, and moves the focus to the text box. A request
 * that comes while a send runs waits until the send ends, so that it does
 * not change the text that is sent.
 *
 * M4, the Urgent toggle (docs/design-m4.md, sections 7.1 and 14.3): it is
 * enabled only when the room is running, the kind is not `fyi`, and the
 * "To" line names at least one recipient (a message for the moderator to
 * route has none). The hub checks the same rules and refuses an urgent post
 * with a text, which shows as each error of a send. A send carries
 * `urgent` only while the toggle is on and enabled. A send with no error
 * turns it off.
 *
 * The phone form (docs/design-phone.md, section 14.2, "Composer"; phone
 * issue 3.2): Enter makes a new line, and only the button sends. The text box
 * grows up to 6 lines, then it scrolls. The recipients, the kind and Urgent
 * open as a sheet; the "To" line stays under the text box.
 */
export function Composer(props: {
  members: MemberView[];
  disabled: boolean;
  onSend: (draft: MessageDraft) => Promise<void>;
  mention?: { name: string; key: number } | null | undefined;
  /**
   * M4 (docs/design-m4.md, sections 7.1 and 14.3): `true` when the room is
   * `running`. The Urgent toggle needs it.
   */
  roomRunning: boolean;
  /**
   * The room, for the held sends of the phone (`heldSends.ts`, issue #632).
   * The desktop gives no store, so there it changes nothing.
   */
  roomId?: string | undefined;
}): JSX.Element {
  const { members, disabled, onSend } = props;
  // The phone: a send of this room that outlives the page (`heldSends.ts`).
  const heldStore = useContext(HeldSendsContext);
  const roomId = props.roomId ?? null;
  const store = roomId === null ? null : heldStore;
  // The held send at the mount: its text shows again (a send that runs, or a failure).
  const [heldAtMount] = useState(() =>
    store === null || roomId === null ? null : store.get(roomId),
  );
  const held = useHeldSend(store, roomId);
  // The number of the send that this composer started (`HeldSends.start`).
  const mine = useRef<number | null>(null);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  // A held send of a composer that went: this composer shows it.
  const other = held !== null && held.id !== mine.current ? held : null;
  const heldSending = other !== null && other.outcome === null;
  const id = useId();
  const ids = {
    text: `${id}-text`,
    kind: `${id}-kind`,
    list: `${id}-names`,
    keys: `${id}-keys`,
    names: `${id}-unknown`,
    to: `${id}-to`,
    notice: `${id}-notice`,
    hint: `${id}-hint`,
    error: `${id}-error`,
    urgent: `${id}-urgent`,
    urgentHelp: `${id}-urgent-help`,
    option: (index: number) => `${id}-name-${index}`,
  };

  const [text, setText] = useState(heldAtMount?.text ?? "");
  const [kind, setKind] = useState<HumanKind>("message");
  const [urgentOn, setUrgentOn] = useState(false);
  const [caret, setCaret] = useState(0);
  const [sending, setSending] = useState(false);
  // The phone (issue #632): the send passed `SEND_TIME_LIMIT_MS` and still runs.
  const [waitingLong, setWaitingLong] = useState(false);
  // The phone: the page of the room waits for the send, at most SEND_TIME_LIMIT_MS.
  usePageBusy(sending && !waitingLong, PAGE_BUSY_SENDING);
  // Design 12 (issue #632): Send is off while the phone has no connection.
  const actionsOff = useActionsOff();
  const [error, setError] = useState<string | null>(null);
  // A sentence after a send that can be in the room (SENT_ANYWAY_KINDS).
  const [sentAnyway, setSentAnyway] = useState<string | null>(null);
  const [timedOut, setTimedOut] = useState(false);
  const [active, setActive] = useState(0);
  // The `@` whose list the human closed with Escape.
  const [closedAt, setClosedAt] = useState<number | null>(null);
  const textBox = useRef<HTMLTextAreaElement>(null);
  // The phone form: the sheet of the recipients, the kind and Urgent.
  const phone = platform.form === "phone";
  const [optionsOpen, setOptionsOpen] = useState(false);
  const optionsButton = useRef<HTMLButtonElement>(null);
  // The title of the sheet takes the focus, so that the sheet opens at its top.
  const optionsTitle = useRef<HTMLHeadingElement>(null);
  const inFlight = useRef(false);
  // The number of the newest send. An answer of an older send changes nothing.
  const sendNumber = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const textNow = useRef(heldAtMount?.text ?? "");
  // The body of the send that had no answer. Enter does not send it again.
  const [unanswered, setUnanswered] = useState<string | null>(null);
  const composing = useRef(false);
  const nextCaret = useRef<number | null>(null);
  // Issue #441 (review P2-1): a send that the human asked for while the parse
  // of this exact text ran. It goes when the outcome of the text comes.
  const [queued, setQueued] = useState<QueuedSend | null>(null);

  // The human is not a recipient: the hub ignores the name of the sender.
  const recipients = useMemo(
    () => members.filter((member) => member.kind !== "human" && !isRemoved(member)),
    [members],
  );
  const names = useMemo(
    () => [...recipients.map((member) => member.name), ALL_MENTION],
    [recipients],
  );
  const roles = useMemo(
    () => new Map(recipients.map((member) => [member.name, member.role])),
    [recipients],
  );
  // The moderator of the room. The hub is the authority: it sends a message
  // with no recipient to the active moderator, or refuses it.
  const moderator = useMemo(
    () => recipients.find((member) => member.kind === "agent" && member.isModerator)?.name ?? null,
    [recipients],
  );

  // The parse runs in the worker (`runner.ts`). While the newest text has no
  // result, Send waits, and after `CHECKING_DELAY_MS` the "To" line says so:
  // the recipients that a send gives are always the ones that the "To" line
  // shows.
  const blank = text.trim().length === 0;
  const outcome = useDraftOutcome(text, !blank);
  const checking = !blank && outcome === null;
  const mentions = useMemo(
    () => (outcome === null ? NO_MENTIONS : mentionsIn(textsOf(outcome, text), names)),
    [outcome, text, names],
  );
  // Issue #441: while a short parse runs (`holding`), the composer shows the
  // names of the last text with an outcome (`settled`), so that a key press
  // does not change the "To" line, the help, the Send button and the height.
  // A send still needs the outcome of the newest text (`canSend`): a send
  // during the parse waits for it (`queued`).
  const [settled, setSettled] = useState<Mentions>(NO_MENTIONS);
  if (!checking && settled !== mentions) {
    setSettled(mentions);
  }
  const slow = useSlowCheck(checking, text);
  const holding = checking && !slow;
  const view = holding ? settled : mentions;
  const mention = useMemo(() => mentionAt(text, caret), [text, caret]);
  const options = useMemo(
    () => (mention === null ? [] : suggestions(names, mention.query)),
    [mention, names],
  );
  const listOpen = mention !== null && options.length > 0 && closedAt !== mention.start && !sending;
  const activeIndex = Math.min(active, Math.max(0, options.length - 1));

  const empty = text.trim().length === 0;
  const stored = kind === "fyi";
  const noRecipient = view.recipients.length === 0;
  const toModerator = noRecipient && !stored && moderator !== null;
  const ready =
    !disabled &&
    !actionsOff.off &&
    !sending &&
    !heldSending &&
    !empty &&
    (stored || !noRecipient || toModerator);
  // Without `holding`, `view` is `mentions`: a send uses the names that show.
  const canSend = ready && !checking;

  // The queued send: a change of the text, of the kind or of the Urgent
  // toggle, or a room that closes, cancels it. When the outcome of its text
  // comes, it goes only if that outcome lets it go (`canSend`), with the
  // names of that outcome. A new room mounts a new composer.
  useEffect(() => {
    if (queued === null) {
      return;
    }
    if (
      queued.text !== text ||
      queued.kind !== kind ||
      queued.urgentOn !== urgentOn ||
      disabled ||
      sending
    ) {
      setQueued(null);
      return;
    }
    if (checking) {
      return;
    }
    setQueued(null);
    if (canSend) {
      void send();
    }
  });
  // The rules of the Urgent toggle (section 7.1). The hub is the authority.
  const urgentBlock = urgentBlockText(props.roomRunning && !disabled, stored, noRecipient);
  const urgent = urgentOn && urgentBlock === null;

  useEffect(() => {
    textNow.current = text;
  }, [text]);

  // The phone: a composer of the room shows; the held send of the room comes here.
  useEffect(() => {
    if (store === null || roomId === null) return;
    return store.attach(roomId);
  }, [store, roomId]);

  /** Clears the text after a send, when it is still the text of the send. */
  function clearText(body: string): void {
    if (textNow.current !== body) return;
    textNow.current = "";
    setText("");
    setCaret(0);
    setKind("message");
    setUrgentOn(false);
    setClosedAt(null);
  }

  // The outcome of a held send of a composer that went (Back, then the room
  // again): shown as this composer shows its own outcome, then taken.
  useEffect(() => {
    if (store === null || other === null || other.outcome === null) return;
    const outcome = other.outcome;
    if (outcome.kind === "sent") {
      clearText(other.text);
    } else if (outcome.kind === "failed") {
      setError(outcome.error);
    } else {
      clearText(other.text);
      setSentAnyway(outcome.error);
    }
    store.take(other.roomId, other.id);
  });

  // No timer outlives the composer.
  useEffect(
    () => () => {
      if (timer.current !== null) {
        clearTimeout(timer.current);
      }
    },
    [],
  );

  // "Message this agent": the last key that the text got.
  const mentionKey = useRef<number | null>(null);
  const request = props.mention ?? null;
  useEffect(() => {
    if (request === null || sending || mentionKey.current === request.key) {
      return;
    }
    mentionKey.current = request.key;
    const current = textNow.current;
    const next = withMention(current, request.name);
    if (next !== current) {
      textNow.current = next;
      setText(next);
      setError(null);
    }
    setCaret(next.length);
    nextCaret.current = next.length;
    textBox.current?.focus();
  }, [request, sending]);

  // Put the caret after a completed name.
  useLayoutEffect(() => {
    const at = nextCaret.current;
    if (at !== null && textBox.current !== null) {
      nextCaret.current = null;
      textBox.current.setSelectionRange(at, at);
    }
  });

  function updateCaret(event: SyntheticEvent<HTMLTextAreaElement>): void {
    setCaret(event.currentTarget.selectionStart);
  }

  function onChange(event: ChangeEvent<HTMLTextAreaElement>): void {
    textNow.current = event.target.value;
    setText(event.target.value);
    setCaret(event.target.selectionStart);
    setActive(0);
    setError(null);
    setSentAnyway(null);
  }

  function choose(name: string, current: MentionQuery): void {
    const result = completeMention(text, current, caret, name);
    setText(result.text);
    setCaret(result.caret);
    setActive(0);
    nextCaret.current = result.caret;
    textBox.current?.focus();
  }

  async function send(): Promise<void> {
    if (inFlight.current) {
      return;
    }
    if (checking && !disabled && !sending && !empty) {
      // The names of the newest text are not known yet: send when they are.
      setQueued({ text, kind, urgentOn });
      return;
    }
    if (!canSend) {
      return;
    }
    sendNumber.current += 1;
    const number = sendNumber.current;
    const current = () => sendNumber.current === number;
    inFlight.current = true;
    setSending(true);
    setError(null);
    setSentAnyway(null);
    setTimedOut(false);
    setWaitingLong(false);
    // The recipients are the ones that the "To" line shows now.
    const draft: MessageDraft = {
      to: mentions.recipients,
      body: text,
      kind,
      replyTo: null,
      urgent,
    };
    let late = false;
    // The phone: the send is held above the page, so that it outlives Back.
    const heldId = store === null || roomId === null ? null : store.start(roomId, draft.body);
    mine.current = heldId;
    const settle = (outcome: SendOutcome): void => {
      if (heldId !== null) store?.finish(heldId, outcome, mounted.current);
    };
    timer.current = setTimeout(() => {
      if (current() && phone) {
        // The phone: the client still holds the change (issue #632). Send
        // stays off until it ends; the page and the text are free again.
        late = true;
        setWaitingLong(true);
      } else if (current()) {
        late = true;
        inFlight.current = false;
        setSending(false);
        setTimedOut(true);
        setUnanswered(draft.body);
        textBox.current?.focus();
      }
    }, SEND_TIME_LIMIT_MS);
    const clearSent = (): void => {
      // After the time limit, the human can have changed the text. Then the
      // text stays.
      if (current()) clearText(draft.body);
    };
    try {
      await onSend(draft);
      settle({ kind: "sent" });
      clearSent();
      if (current()) {
        setTimedOut(false);
        setUnanswered(null);
      }
    } catch (reason) {
      const coreError = toCoreError(reason);
      const maybe = SENT_ANYWAY_KINDS.includes(coreError.kind);
      settle({ kind: maybe ? "maybe" : "failed", error: errorText(coreError) });
      if (maybe) {
        // The message can be in the room: no text to send again.
        clearSent();
        if (current()) {
          setSentAnyway(errorText(coreError));
          setTimedOut(false);
          setUnanswered(null);
        }
      } else if (current()) {
        // Show the text of the core. Decide on nothing in it.
        setError(errorText(coreError));
        setTimedOut(false);
        setUnanswered(null);
      }
    } finally {
      if (current()) {
        if (timer.current !== null) {
          clearTimeout(timer.current);
          timer.current = null;
        }
        inFlight.current = false;
        setSending(false);
        setWaitingLong(false);
        if (!late) {
          textBox.current?.focus();
        }
      }
    }
  }

  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>): void {
    // An input method uses Enter to end a composition. WebKit sends that
    // keydown after `compositionend`, with `isComposing` false and key code
    // 229, so check all three.
    if (composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
      return;
    }
    if (listOpen && mention !== null) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const step = event.key === "ArrowDown" ? 1 : -1;
        setActive((activeIndex + step + options.length) % options.length);
        return;
      }
      if ((event.key === "Enter" && !event.shiftKey) || event.key === "Tab") {
        const name = options[activeIndex];
        if (name !== undefined) {
          event.preventDefault();
          choose(name, mention);
          return;
        }
      }
      if (event.key === "Escape") {
        event.preventDefault();
        setClosedAt(mention.start);
        return;
      }
    }
    if (
      !phone &&
      event.key === "Enter" &&
      !event.shiftKey &&
      !event.altKey &&
      !event.ctrlKey &&
      !event.metaKey
    ) {
      // Enter never adds a line. Shift+Enter does.
      event.preventDefault();
      // The same text after a send with no answer: only a click on "Send
      // again" sends it, so that one Enter cannot send it two times.
      if (unanswered !== null && unanswered === text) {
        return;
      }
      void send();
    }
  }

  const route = slow ? CHECKING_TEXT : routeText(view, stored, moderator);
  const warning = typoWarning(view.unknown, names);
  const others = otherTokensText(view.unknown, names);
  const hint = disabled ? DISABLED_TEXT : null;
  const describedBy = [
    error === null ? null : ids.error,
    timedOut ? ids.notice : null,
    ids.to,
    warning === null ? null : ids.names,
    hint === null ? null : ids.hint,
    ids.keys,
  ]
    .filter((value) => value !== null)
    .join(" ");

  const urgentHelp = (
    <p id={ids.urgentHelp} className="hint composer-urgent-help">
      {urgentBlock ?? URGENT_HELP}
    </p>
  );
  const kindField = (
    <label className="composer-kind" htmlFor={ids.kind}>
      <span>Kind</span>
      <select
        id={ids.kind}
        value={kind}
        disabled={sending}
        onChange={(event) => {
          const next = HUMAN_KINDS.find((value) => value === event.target.value);
          if (next !== undefined) {
            setKind(next);
          }
        }}
      >
        {HUMAN_KINDS.map((value) => (
          <option key={value} value={value}>
            {HUMAN_KIND_LABELS[value]}
          </option>
        ))}
      </select>
    </label>
  );
  const urgentField = (
    <label className="composer-urgent" htmlFor={ids.urgent}>
      <input
        id={ids.urgent}
        type="checkbox"
        checked={urgent}
        disabled={sending || urgentBlock !== null}
        aria-describedby={ids.urgentHelp}
        onChange={(event) => setUrgentOn(event.target.checked)}
      />
      <span>Urgent</span>
    </label>
  );
  const sendButton = (
    <button
      type="submit"
      className="primary"
      // During a short parse, Send keeps its look, and a send waits
      // for the outcome of the newest text (issue #441).
      disabled={holding ? !ready : !canSend}
      aria-busy={sending || heldSending}
      aria-describedby={joinIds(ids.to, actionsOff.noteId)}
    >
      {sending || heldSending
        ? "Sending…"
        : unanswered !== null && unanswered === text
          ? "Send again"
          : "Send"}
    </button>
  );

  return (
    <form
      className="composer"
      aria-label="Composer"
      onSubmit={(event) => {
        event.preventDefault();
        void send();
      }}
    >
      <label className="composer-sr-only" htmlFor={ids.text}>
        Message
      </label>
      <div className="composer-field">
        <textarea
          ref={textBox}
          id={ids.text}
          className="composer-text"
          rows={3}
          value={text}
          readOnly={sending && !waitingLong}
          placeholder="Write a message. Name an agent with @."
          aria-describedby={describedBy}
          aria-invalid={error !== null}
          aria-autocomplete="list"
          aria-controls={listOpen ? ids.list : undefined}
          aria-activedescendant={listOpen ? ids.option(activeIndex) : undefined}
          onChange={onChange}
          onSelect={updateCaret}
          onKeyDown={onKeyDown}
          onCompositionStart={() => {
            composing.current = true;
          }}
          onCompositionEnd={() => {
            composing.current = false;
          }}
          onBlur={() => {
            if (mention !== null) {
              setClosedAt(mention.start);
            }
          }}
          onFocus={() => setClosedAt(null)}
        />
        {listOpen && mention !== null && (
          <div id={ids.list} className="composer-names" role="listbox" aria-label="Members">
            {options.map((name, index) => (
              <div
                key={name}
                id={ids.option(index)}
                role="option"
                tabIndex={-1}
                aria-selected={index === activeIndex}
                className={
                  index === activeIndex ? "composer-name composer-name-active" : "composer-name"
                }
                // `mousedown` keeps the focus in the text box. The keys of the
                // text box select a name, so the option needs no key handler.
                onMouseDown={(event) => {
                  event.preventDefault();
                  choose(name, mention);
                }}
              >
                <span className="composer-name-text">@{name}</span>
                <bdi className="composer-name-role">
                  {name === ALL_MENTION ? "each agent" : (roles.get(name) ?? "")}
                </bdi>
              </div>
            ))}
          </div>
        )}
      </div>
      {/* Issue #414: in a low window, only this part scrolls. The text box
          stays visible, and the list of names above it is not cut. */}
      <div className="composer-below">
        <div className="composer-status composer-sr-only" role="status">
          {listOpen ? `${options.length} ${options.length === 1 ? "name" : "names"}.` : ""}
        </div>
        {error !== null && (
          <p id={ids.error} className="field-error composer-error" role="alert">
            {error}
          </p>
        )}
        {timedOut && (
          <p id={ids.notice} className="field-error" role="alert">
            {SEND_TIMEOUT_TEXT}
          </p>
        )}
        {(waitingLong || heldSending) && (
          <p className="composer-sent-anyway" role="status">
            {PHONE_SEND_WAIT_TEXT}
          </p>
        )}
        <ActionsOffNote state={actionsOff} />
        {sentAnyway !== null && (
          <p className="composer-sent-anyway" role="status">
            {sentAnyway}
          </p>
        )}
        <p
          id={ids.to}
          className={
            noRecipient && !stored && !toModerator ? "composer-to composer-to-none" : "composer-to"
          }
        >
          {route}
          {others !== null && <span className="composer-others"> {others}</span>}
        </p>
        {warning !== null && (
          <p id={ids.names} className="field-error">
            {warning}
          </p>
        )}
        {hint !== null && (
          <p id={ids.hint} className="hint">
            {hint}
          </p>
        )}
        {!phone && urgentHelp}
        {phone ? (
          <div className="composer-actions composer-phone-actions">
            <button
              ref={optionsButton}
              type="button"
              className="composer-phone-options"
              aria-haspopup="dialog"
              disabled={sending}
              onClick={() => setOptionsOpen(true)}
            >
              {PHONE_OPTIONS_LABEL}
              {HUMAN_KIND_LABELS[kind]}
              {urgent ? " · Urgent" : ""}
            </button>
            <p id={ids.keys} className="hint composer-keys">
              {PHONE_KEYS_TEXT}
            </p>
            {sendButton}
          </div>
        ) : (
          <div className="composer-actions">
            {kindField}
            {urgentField}
            <p id={ids.keys} className="hint composer-keys">
              Enter sends. Shift+Enter adds a line.
            </p>
            {sendButton}
          </div>
        )}
      </div>
      {phone && optionsOpen && (
        <Modal
          titleId={`${id}-options`}
          initialFocus={optionsTitle}
          returnFocus={[optionsButton, textBox]}
          busy={false}
          onClose={() => setOptionsOpen(false)}
        >
          <h2 id={`${id}-options`} ref={optionsTitle} tabIndex={-1}>
            Recipients, kind and urgent
          </h2>
          <p className="composer-to">{route}</p>
          <fieldset className="composer-phone-names">
            <legend>Name a recipient in the message</legend>
            {names.map((name) => (
              <button
                key={name}
                type="button"
                disabled={sending}
                onClick={() => setText((current) => withMention(current, name))}
              >
                @{name}
                {name === ALL_MENTION ? " (each agent)" : ""}
              </button>
            ))}
          </fieldset>
          {kindField}
          {urgentField}
          {urgentHelp}
          <div className="composer-phone-done">
            <button type="button" className="primary" onClick={() => setOptionsOpen(false)}>
              Done
            </button>
          </div>
        </Modal>
      )}
    </form>
  );
}

/** The phone form: the keys of the text box (docs/design-phone.md, section 14.2). */
export const PHONE_KEYS_TEXT = "Enter adds a line. Only the Send button sends.";

/** The phone form: the start of the button that opens the sheet of the recipients, the kind and urgent. */
export const PHONE_OPTIONS_LABEL = "To, kind: ";

/**
 * The help of the Urgent toggle (section 7.1). The owner chose a text that
 * is true for each CLI: one CLI takes the message at once, the other at the
 * next tool call or as the next turn, and Stop turn does not always cancel a
 * message that the CLI took.
 */
export const URGENT_HELP =
  "A working agent gets an urgent message during its current turn, when its CLI can take it, or else in its next turn. An urgent message does not stop the work. To stop the work, use Stop turn before you send.";

/** A send that waits for the outcome of its text (issue #441). */
type QueuedSend = { text: string; kind: HumanKind; urgentOn: boolean };

/**
 * `true` when a parse has run `CHECKING_DELAY_MS` with no outcome for the
 * newest text. A new text before that time starts the wait again. After that
 * time the value stays `true` until the newest text has an outcome, so that
 * a key press does not show the old names again (review P2-2).
 */
function useSlowCheck(checking: boolean, text: string): boolean {
  const [slow, setSlow] = useState(false);
  if (!checking && slow) {
    setSlow(false);
  }
  // biome-ignore lint/correctness/useExhaustiveDependencies: each new `text` starts the wait again.
  useEffect(() => {
    if (!checking || slow) {
      return;
    }
    const timer = setTimeout(() => setSlow(true), CHECKING_DELAY_MS);
    return () => clearTimeout(timer);
  }, [checking, text, slow]);
  return checking && slow;
}

/** Why the Urgent toggle is off, or `null` when the message can be urgent. */
export function urgentBlockText(
  roomRunning: boolean,
  stored: boolean,
  noRecipient: boolean,
): string | null {
  if (!roomRunning) {
    return "An urgent message needs a running room.";
  }
  if (stored) {
    return "An FYI cannot be urgent. Select another kind.";
  }
  if (noRecipient) {
    return "An urgent message needs a recipient. Name an agent with @, or use @all.";
  }
  return null;
}

/** The "To" line: who gets the message. */
const NO_MENTIONS: Mentions = { recipients: [], unknown: [] };

/** The hint while the room takes no message (a closed room). */
export const DISABLED_TEXT = "The room is closed. You cannot send messages now.";

/** The "To" line with no recipient in a room with no moderator: Send waits. */
export const NO_RECIPIENT_TEXT =
  "To: nobody. Name an agent with @, or use @all. This room has no moderator.";

/** The "To" line while the parse of the newest text runs. */
export const CHECKING_TEXT = "To: checking the names…";

/**
 * The "To" line. `moderator` is the name of the moderator of the room, or
 * `null` when the room has none.
 */
export function routeText(mentions: Mentions, stored: boolean, moderator: string | null): string {
  const { recipients } = mentions;
  if (stored) {
    const named = recipients.length === 0 ? "" : ` Named: ${namesText(recipients)}.`;
    return `To: nobody. An FYI is stored only: no agent gets it.${named}`;
  }
  if (recipients.length === 0) {
    return moderator === null
      ? NO_RECIPIENT_TEXT
      : `To: the moderator, ${moderator}. With no name, the message goes to the moderator.`;
  }
  return `To: ${namesText(recipients)}.`;
}

function namesText(recipients: readonly string[]): string {
  return recipients.includes(ALL_MENTION) ? "all agents" : recipients.join(", ");
}

/** A warning for each unknown token that is probably a wrong spelling of a name. */
function typoWarning(unknown: readonly string[], names: readonly string[]): string | null {
  const typos = unknown
    .map((token) => ({ token, name: likelyMeant(token, names) }))
    .filter((item): item is { token: string; name: string } => item.name !== null)
    .slice(0, MAX_LISTED_UNKNOWN);
  if (typos.length === 0) {
    return null;
  }
  const items = typos.map(({ token, name }) => `@${token} (did you mean @${name}?)`).join(", ");
  return `Not a member, so not a recipient: ${items}.`;
}

/** The unknown tokens that are not probably a name: listed only. */
function otherTokensText(unknown: readonly string[], names: readonly string[]): string | null {
  const others = unknown.filter((token) => likelyMeant(token, names) === null);
  if (others.length === 0) {
    return null;
  }
  const listed = others
    .slice(0, MAX_LISTED_UNKNOWN)
    .map((token) => `@${token}`)
    .join(", ");
  const more =
    others.length > MAX_LISTED_UNKNOWN ? ` and ${others.length - MAX_LISTED_UNKNOWN} more` : "";
  return `Not members, so not recipients: ${listed}${more}.`;
}
