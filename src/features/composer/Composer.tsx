import {
  type ChangeEvent,
  type JSX,
  type KeyboardEvent,
  type SyntheticEvent,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageDraft } from "../../bindings/MessageDraft";
import type { MessageKind } from "../../bindings/MessageKind";
import { toCoreError } from "../../core/errors";
import { isRemoved } from "../../state/members";
import {
  ALL_MENTION,
  completeMention,
  type MentionQuery,
  mentionAt,
  parseMentions,
  suggestions,
} from "./mentions";
import "./composer.css";

/** The kinds that the human can send. Only the app sends `system` (PRD 9). */
export type HumanKind = Exclude<MessageKind, "system">;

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

/** The most unknown names that the error lists. */
const MAX_LISTED_UNKNOWN = 5;

/**
 * The composer (PRD 4 F4, PRD 11.3).
 *
 * `members` holds each member of the room that is not removed, also the
 * human, in the order of the snapshot. The human can send to each other
 * member and to `@all`. The recipients are the `@names` in the text. M1 has
 * no moderator, so a message needs a recipient.
 *
 * `onSend` gets `to` as member names (design 8.1), the kind, and
 * `replyTo: null`. It rejects with a `CoreError`: the message shows below the
 * text box, and the text stays. `disabled` is `true` when the room does not
 * take messages: the human can still write, but cannot send.
 *
 * Keys: Enter sends, Shift+Enter adds a line. Enter that ends an input method
 * composition does not send. When the list of names is open, the arrow keys
 * select a name, Enter or Tab puts it in the text, and Escape closes the list.
 *
 * Layout (design 8.4): `RoomView` puts this component below the timeline, with
 * the height of its content. The text box has a maximum height and scrolls.
 */
export function Composer(props: {
  members: MemberView[];
  disabled: boolean;
  onSend: (draft: MessageDraft) => Promise<void>;
}): JSX.Element {
  const { members, disabled, onSend } = props;
  const id = useId();
  const ids = {
    text: `${id}-text`,
    kind: `${id}-kind`,
    list: `${id}-names`,
    keys: `${id}-keys`,
    names: `${id}-unknown`,
    hint: `${id}-hint`,
    error: `${id}-error`,
    option: (index: number) => `${id}-name-${index}`,
  };

  const [text, setText] = useState("");
  const [kind, setKind] = useState<HumanKind>("message");
  const [caret, setCaret] = useState(0);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [active, setActive] = useState(0);
  // The `@` whose list the human closed with Escape.
  const [closedAt, setClosedAt] = useState<number | null>(null);
  const textBox = useRef<HTMLTextAreaElement>(null);
  const inFlight = useRef(false);
  const composing = useRef(false);
  const nextCaret = useRef<number | null>(null);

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

  const mentions = useMemo(() => parseMentions(text, names), [text, names]);
  const mention = useMemo(() => mentionAt(text, caret), [text, caret]);
  const options = useMemo(
    () => (mention === null ? [] : suggestions(names, mention.query)),
    [mention, names],
  );
  const listOpen = mention !== null && options.length > 0 && closedAt !== mention.start && !sending;
  const activeIndex = Math.min(active, Math.max(0, options.length - 1));

  const empty = text.trim().length === 0;
  const noRecipient = mentions.recipients.length === 0;
  const hasUnknown = mentions.unknown.length > 0;
  const canSend = !disabled && !sending && !empty && !noRecipient && !hasUnknown;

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
    setText(event.target.value);
    setCaret(event.target.selectionStart);
    setActive(0);
    setError(null);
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
    if (inFlight.current || !canSend) {
      return;
    }
    inFlight.current = true;
    setSending(true);
    setError(null);
    const draft: MessageDraft = { to: mentions.recipients, body: text, kind, replyTo: null };
    try {
      await onSend(draft);
      setText("");
      setCaret(0);
      setKind("message");
      setClosedAt(null);
    } catch (reason) {
      // Show the text of the core. Decide on nothing in it.
      setError(toCoreError(reason).message);
    } finally {
      inFlight.current = false;
      setSending(false);
      textBox.current?.focus();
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
      event.key === "Enter" &&
      !event.shiftKey &&
      !event.altKey &&
      !event.ctrlKey &&
      !event.metaKey
    ) {
      // Enter never adds a line. Shift+Enter does.
      event.preventDefault();
      void send();
    }
  }

  const unknownText = hasUnknown ? unknownNamesText(mentions.unknown) : null;
  let hint: string | null = null;
  if (disabled) {
    hint = "The room is not running. You cannot send messages now.";
  } else if (noRecipient && !hasUnknown) {
    hint = "Name at least one agent with @, or use @all. This room has no moderator.";
  }
  const describedBy = [
    error === null ? null : ids.error,
    unknownText === null ? null : ids.names,
    hint === null ? null : ids.hint,
    ids.keys,
  ]
    .filter((value) => value !== null)
    .join(" ");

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
          readOnly={sending}
          placeholder="Write a message. Name an agent with @."
          aria-describedby={describedBy}
          aria-invalid={error !== null || hasUnknown}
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
      <div className="composer-status composer-sr-only" role="status">
        {listOpen ? `${options.length} ${options.length === 1 ? "name" : "names"}.` : ""}
      </div>
      {error !== null && (
        <p id={ids.error} className="field-error composer-error" role="alert">
          {error}
        </p>
      )}
      {unknownText !== null && (
        <p id={ids.names} className="field-error">
          {unknownText}
        </p>
      )}
      {hint !== null && (
        <p id={ids.hint} className="hint">
          {hint}
        </p>
      )}
      <div className="composer-actions">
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
        <p id={ids.keys} className="hint composer-keys">
          Enter sends. Shift+Enter adds a line.
        </p>
        <button type="submit" className="primary" disabled={!canSend} aria-busy={sending}>
          {sending ? "Sending…" : "Send"}
        </button>
      </div>
    </form>
  );
}

function unknownNamesText(unknown: readonly string[]): string {
  const listed = unknown
    .slice(0, MAX_LISTED_UNKNOWN)
    .map((name) => `@${name}`)
    .join(", ");
  const more =
    unknown.length > MAX_LISTED_UNKNOWN ? ` and ${unknown.length - MAX_LISTED_UNKNOWN} more` : "";
  const subject = unknown.length === 1 ? "is not a member" : "are not members";
  return `${listed}${more} ${subject} of this room. Name an agent or @all, or put the text in backticks.`;
}
