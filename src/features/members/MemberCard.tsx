import {
  type JSX,
  memo,
  type RefObject,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { errorKey, errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import type { MemberActivity } from "../../state/reducer";
import { ActionsOffNote, describedBy as joinIds, useActionsOff } from "../actionsOff/actionsOff";
import { ABOUT_LABEL } from "../agentForm/validate";
import { pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import { ContextActionsPart, ContextMeter, type MemberM3Calls } from "./ContextControls";
import {
  canDeleteWorktree,
  DeleteWorktreeControl,
  type Fact,
  FactRows,
  RemoveControl,
  worktreeFacts,
} from "./MemberActions";
import {
  activityLine,
  ERROR_TEXT_LIMIT,
  effortLabel,
  errorHint,
  firstChars,
  holdText,
  modelLabel,
  ROLE_LIMIT,
  routeLabel,
  stateLabel,
  stateTone,
} from "./memberText";
import { PresetWarningBadge } from "./PresetWarningBadge";
import { memberWarning } from "./presetWarning";
import type { WorktreeRead } from "./useWorktreeStatus";

/** How long Retry stays busy after a reply with no error, when no new member value comes. */
export const RETRY_WAIT_MS = 15_000;

/** The phone: why Back waits while Retry runs. */
export const RETRY_REASON = pageWriteReason("Retrying the agent.");

export type MemberCardProps = {
  member: MemberView;
  /** The status of the provider of the member. `undefined` when the panel has none. */
  provider: ProviderStatus | undefined;
  /** The live activity of the member. `undefined` when no event arrived. */
  activity: MemberActivity | undefined;
  /**
   * Retries the member. Resolves with `true` when the new value of the member
   * already came before the reply (then the card does not wait for it).
   */
  onRetry: (memberId: string) => Promise<boolean>;
  /** The room switch "Full auto for every agent" is on (#500). */
  roomFullAuto: boolean;
  /** The turn limit of the room, for the text of a `turn_limit` hold. */
  turnLimit: number | null;
  /** The last worktree status of the member. `undefined` before the first answer. */
  worktree: WorktreeRead | undefined;
  /** The room is closed: Delete worktree is possible. */
  roomClosed: boolean;
  /** Removes the member. `undefined`: the card offers no Remove. Rejects with a `CoreError`. */
  onRemove: ((memberId: string) => Promise<void>) | undefined;
  /** Deletes the worktree of the member. Rejects with a `CoreError`. */
  onDeleteWorktree: (memberId: string, force: boolean) => Promise<void>;
  /** Asks for a new read of the worktree status. */
  onWorktreeChanged: (memberId: string) => void;
  /** Moves the focus when the card goes away with the focus in Remove. */
  onFocusLost: () => void;
  /**
   * M5: the moderator only. The count of messages that wait for its gate
   * decision (`RoomSummary.waiting`).
   */
  waiting?: number | undefined;
  /** M5: opens "Replace moderator". `undefined`: the card offers no Replace. */
  onReplace?: ((memberId: string) => void) | undefined;
} & MemberM3Calls;

/** The line of "More" on the card of each moderator (design-m5 15.2). */
export const NO_REPO_ACCESS = "No repository access.";

/**
 * The line of "More" for a moderator of an earlier version with a worktree
 * (design-m5 13.6 and 15.2).
 */
export function earlierWorktreeText(path: string, branch: string | null): string {
  const where = branch === null || branch.length === 0 ? path : `${path} (branch ${branch})`;
  return `Earlier worktree: ${where}. The moderator does not use it, and the app does not delete it.`;
}

/** The label of a model on the card: "Provider default" for the default of the CLI. */
export function cardModelLabel(model: string | null): string {
  return model === null || model.trim().length === 0 ? "Provider default" : modelLabel(model);
}

/**
 * The card of one agent (PRD 11.4, the parts of M1). It shows the `MemberView`
 * that the core sent and computes no state.
 *
 * M5 (docs/design-m5.md, section 15.2): the card shows the basic data only:
 * the head with the badges and the state, one line (role, provider, model,
 * effort), the meter, the counts, the activity and the error. "More"
 * (folded) holds the route, the worktree facts and the working directory.
 * Each detail is edited in the agent dialog (Edit). The moderator card has
 * Replace in place of Remove, and "More" says that it has no repository
 * access.
 *
 * The card is `memo`: an activity event changes only the `activity` value of
 * its own member, so only that card renders again.
 *
 * Each text from the core or from an agent is React text, in an element with
 * `dir="auto"` (the CSS isolates it), so that it cannot change the order of
 * the text around it.
 */
export const MemberCard = memo(function MemberCard(props: MemberCardProps): JSX.Element {
  const { member, provider, activity } = props;
  const id = useId();
  const card = useRef<HTMLElement>(null);
  const tone = stateTone(member.state);
  const route = routeLabel(member.route);
  const warning = memberWarning(member, props.roomFullAuto);
  const line = member.state === "running" ? activityLine(activity) : null;
  const providerName = provider?.displayName ?? member.provider ?? "Unknown";
  const error = member.error;
  const state =
    member.state === "held" ? holdText(member.hold, props.turnLimit) : stateLabel(member.state);
  const facts = worktreeFacts(member, props.worktree);
  // The app never deletes the earlier worktree of a moderator (design-m5
  // 13.6: M5 adds no button that deletes it; the user removes it with git).
  const deletable =
    !member.isModerator && canDeleteWorktree(member, props.roomClosed, props.worktree);
  const capabilities = provider?.capabilities ?? null;
  // The moderator is replaced, never removed (design-m5 13.1).
  const replace = member.isModerator && !props.roomClosed ? props.onReplace : undefined;
  const lineParts = [
    ...(member.role.length > 0
      ? [{ key: "role", label: "Role", text: firstChars(member.role, ROLE_LIMIT) }]
      : []),
    { key: "provider", label: "Provider", text: providerName },
    { key: "model", label: "Model", text: cardModelLabel(member.model) },
    // An effort with no value is the default of the CLI: the line leaves it out.
    ...(member.effort === null
      ? []
      : [{ key: "effort", label: "Effort", text: effortLabel(member.effort) }]),
  ];
  // "More": the route, the worktree facts (not for a moderator: it has no
  // repository access, and an earlier worktree has its own line), the
  // working directory.
  const moreFacts: Fact[] = [
    // Issue #428: the description that the other agents read.
    ...(member.about.length === 0
      ? []
      : [{ term: ABOUT_LABEL, value: member.about, untrusted: true }]),
    ...(route === null ? [] : [{ term: "Route", value: route.text }]),
    ...(member.isModerator ? [] : facts),
    ...(member.cwd === null || member.isModerator
      ? []
      : [{ term: "Working directory", value: member.cwd, untrusted: true }]),
  ];

  return (
    // The card takes the focus when its Retry button goes away (see
    // `MemberErrorPart`), so that the keyboard focus is not lost. The flags
    // describe the card, so a screen reader that lands on it reads them.
    <article
      ref={card}
      className={`member-card member-card-${tone}`}
      aria-labelledby={`${id}-name`}
      aria-describedby={`${id}-flags`}
      tabIndex={-1}
    >
      {/* The heading comes first in the DOM, so that a screen reader that
          moves by heading reads the flags next. The CSS shows the flags
          above the name, on their own line: a long name or a long activity
          text cannot push them out of the card. */}
      <h3 id={`${id}-name`} className="member-name members-untrusted" dir="auto">
        {member.name}
      </h3>
      <div className="member-flags" id={`${id}-flags`}>
        {member.isModerator && <span className="badge member-moderator">Moderator</span>}
        {warning !== null && <PresetWarningBadge warning={warning} />}
        {route?.warning === true && <span className="badge badge-warning">{route.text}</span>}
        <span className={`member-state member-state-${tone}`}>
          <span className="member-state-mark" aria-hidden="true" />
          <span className="members-sr-only">State: </span>
          {state}
        </span>
      </div>
      <p className="member-line">
        {lineParts.map((part, index) => (
          <span key={part.key}>
            {index > 0 && (
              <span className="member-line-dot" aria-hidden="true">
                {" · "}
              </span>
            )}
            <span className="members-sr-only">{part.label}: </span>
            <span className={`member-line-${part.key} members-untrusted`} dir="auto">
              {part.text}
            </span>
          </span>
        ))}
      </p>
      <ContextMeter member={member} capabilities={capabilities} />
      <p className="member-counts">
        <span>Pending deliveries: {member.pendingDeliveries}</span>
        {member.isModerator && props.waiting !== undefined && (
          <span>Waiting for a decision: {props.waiting}</span>
        )}
      </p>
      {line !== null && (
        <div className="member-activity">
          <span className="member-activity-label">{line.kind === "tool" ? "Tool:" : "Now:"}</span>
          {/* The box clips at the top, so the newest text stays in view. */}
          <div className="member-activity-clip">
            <span className="member-activity-text members-untrusted" dir="auto">
              {line.text}
            </span>
          </div>
        </div>
      )}
      {member.state === "error" && (
        <MemberErrorPart
          // A new error starts a new part: no old "Retry failed" text stays.
          key={error === null ? "" : errorKey(error)}
          member={member}
          provider={provider}
          onRetry={props.onRetry}
          card={card}
        />
      )}
      {member.state === "held" && member.hold?.reason === "rate_limited" && (
        <HoldRetry
          // A new hold starts a new part.
          key={member.hold.until ?? "none"}
          member={member}
          onRetry={props.onRetry}
        />
      )}
      <details className="member-more">
        <summary>More</summary>
        {member.isModerator && <p className="member-more-line">{NO_REPO_ACCESS}</p>}
        {member.isModerator && member.worktreePath !== null && (
          <p className="member-more-line members-untrusted" dir="auto">
            {earlierWorktreeText(member.worktreePath, member.branch)}
          </p>
        )}
        {moreFacts.length > 0 && (
          <dl className="member-facts">
            <FactRows facts={moreFacts} />
          </dl>
        )}
      </details>
      <ContextActionsPart
        member={member}
        capabilities={capabilities}
        roomClosed={props.roomClosed}
        onCompact={props.onCompact}
        onRestart={props.onRestart}
        onStopTurn={props.onStopTurn}
        onStartFresh={props.onStartFresh}
        onOpenAgent={props.onOpenAgent}
        onOpenEdit={props.onOpenEdit}
      />
      {(props.onRemove !== undefined || replace !== undefined || deletable) && (
        <div className="member-actions">
          {replace !== undefined && (
            <button
              type="button"
              aria-haspopup="dialog"
              aria-label={`Replace ${member.name}`}
              onClick={() => replace(member.id)}
            >
              Replace
            </button>
          )}
          {props.onRemove !== undefined && (
            <RemoveControl
              member={member}
              onRemove={props.onRemove}
              onFocusLost={props.onFocusLost}
            />
          )}
          {deletable && (
            <DeleteWorktreeControl
              member={member}
              read={props.worktree}
              onDeleteWorktree={props.onDeleteWorktree}
              onDone={props.onWorktreeChanged}
            />
          )}
        </div>
      )}
    </article>
  );
});

/**
 * The error of a member in the state `error`, with Retry (design 7, "What the
 * UI shows"). The part exists only in that state and has a key for each
 * error, so its local state (the running Retry and its error) starts again at
 * each new error.
 */
function MemberErrorPart(props: {
  member: MemberView;
  provider: ProviderStatus | undefined;
  /**
   * Retries the member. Resolves with `true` when the new value of the member
   * already came before the reply (then the card does not wait for it).
   */
  onRetry: (memberId: string) => Promise<boolean>;
  card: RefObject<HTMLElement | null>;
}): JSX.Element {
  const { member, provider, onRetry, card } = props;
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  // Retry is busy in two steps:
  // 1. `pending`: from the click until the call settles. The ref also blocks
  //    a second click before React renders the busy button.
  // 2. `waitingOn`: after a reply with no error, until the core sends a new
  //    value of the member. The reply of `retry_member` can arrive before
  //    `member://changed`. When the panel says that the new value already
  //    came (the member is in `error` again before the reply), the card does
  //    not wait. If no new value comes in `RETRY_WAIT_MS`, Retry is
  //    active again. A new read of the room (a resync, or the window that
  //    comes back to the front) also gives a new value.
  const running = useRef(false);
  const [pending, setPending] = useState(false);
  // The phone: the page of the card waits for the call, at most 30 s.
  const write = usePageWrite(pending, RETRY_REASON, {
    key: `retry:${member.id}`,
    what: `The retry of ${member.name} failed`,
    roomId: member.roomId,
  });
  const [waitingOn, setWaitingOn] = useState<MemberView | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  // The newest member value, for the end of a call that started with an older one.
  const latest = useRef(member);
  useLayoutEffect(() => {
    latest.current = member;
  }, [member]);
  const waiting = waitingOn !== null && waitingOn === member;
  const busy = pending || waiting;
  const error = member.error;
  const text = error === null ? "" : errorText(error);
  const message =
    text.trim().length === 0
      ? "The agent stopped with an error."
      : firstChars(text, ERROR_TEXT_LIMIT);
  const kind = error?.kind ?? "other";
  const loginCommand = kind === "login_needed" ? (provider?.loginCommand.trim() ?? "") : "";

  // When the member leaves the state `error`, this part goes away. If the
  // focus is in it (for example on Retry), move the focus to the card. A layout
  // effect cleans up before React removes the elements, so the check can see
  // the focus.
  useLayoutEffect(() => {
    const element = root.current;
    return () => {
      if (element?.contains(document.activeElement) === true) {
        card.current?.focus();
      }
    };
  }, [card]);

  // The time limit of step 2.
  useEffect(() => {
    if (!waiting || pending) {
      return;
    }
    const timer = setTimeout(() => setWaitingOn(null), RETRY_WAIT_MS);
    return () => clearTimeout(timer);
  }, [waiting, pending]);

  // Design 12 (issue #632): Retry is off while the phone has no connection.
  const actionsOff = useActionsOff();
  async function retry(): Promise<void> {
    if (running.current || busy || actionsOff.off) {
      return;
    }
    running.current = true;
    setPending(true);
    setWaitingOn(null);
    setFailure(null);
    try {
      const came = await onRetry(member.id);
      write.succeeded();
      // When the new value already came (the same error again, before the
      // reply), the result is on the screen: do not wait for another value.
      setWaitingOn(came ? null : latest.current);
    } catch (reason: unknown) {
      write.failed(reason);
      setFailure(firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT));
    } finally {
      running.current = false;
      setPending(false);
    }
  }

  return (
    <div className="member-error" ref={root}>
      {/* The text can be long and scroll, so the box takes the keyboard
          focus (WCAG 2.1.1), as the brief box of the room does. */}
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus. */}
      <section className="member-error-message" aria-label={`Error of ${member.name}`} tabIndex={0}>
        <span className="members-untrusted" dir="auto">
          {message}
        </span>
      </section>
      {loginCommand.length > 0 && (
        <div className="member-login">
          <label htmlFor={`${id}-login`}>Login command</label>
          <input
            id={`${id}-login`}
            className="member-login-command"
            type="text"
            readOnly
            value={loginCommand}
            dir="auto"
            spellCheck={false}
            autoComplete="off"
            onFocus={(event) => event.currentTarget.select()}
          />
        </div>
      )}
      <p className="hint" id={`${id}-hint`}>
        {errorHint(kind)}
      </p>
      {/* `aria-disabled` and not `disabled`: a disabled button loses the
          keyboard focus. The click does nothing while Retry is busy. The
          name holds the agent name, because each card can have a Retry. */}
      <button
        type="button"
        className="member-retry"
        aria-label={`${busy ? "Retrying…" : "Retry"} ${member.name}`}
        aria-disabled={busy || actionsOff.off}
        aria-describedby={joinIds(`${id}-hint`, actionsOff.noteId)}
        onClick={() => void retry()}
      >
        {busy ? "Retrying…" : "Retry"}
      </button>
      <ActionsOffNote state={actionsOff} />
      {failure !== null && (
        <p className="field-error" role="alert">
          Retry failed:{" "}
          <span className="members-untrusted" dir="auto">
            {failure}
          </span>
        </p>
      )}
    </div>
  );
}

/**
 * Retry for a rate-limited hold (#211; docs/design-m2.md, 6.2 and 11.4). The
 * member tries again by itself at the time of its hold. A `Retry` of the user
 * claims at once. The button is busy from the click until the call settles,
 * and after a reply with no error until a new value of the member comes, at
 * most `RETRY_WAIT_MS` (as Retry of `MemberErrorPart`).
 */
function HoldRetry(props: {
  member: MemberView;
  onRetry: (memberId: string) => Promise<boolean>;
}): JSX.Element {
  const { member, onRetry } = props;
  const id = useId();
  const running = useRef(false);
  const [pending, setPending] = useState(false);
  // The phone: the page of the card waits for the call, at most 30 s.
  const write = usePageWrite(pending, RETRY_REASON, {
    key: `retry:${member.id}`,
    what: `The retry of ${member.name} failed`,
    roomId: member.roomId,
  });
  const [waitingOn, setWaitingOn] = useState<MemberView | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const latest = useRef(member);
  useLayoutEffect(() => {
    latest.current = member;
  }, [member]);
  const waiting = waitingOn !== null && waitingOn === member;
  const busy = pending || waiting;

  useEffect(() => {
    if (!waiting || pending) {
      return;
    }
    const timer = setTimeout(() => setWaitingOn(null), RETRY_WAIT_MS);
    return () => clearTimeout(timer);
  }, [waiting, pending]);

  // Design 12 (issue #632): Retry is off while the phone has no connection.
  const actionsOff = useActionsOff();
  async function retry(): Promise<void> {
    if (running.current || busy || actionsOff.off) {
      return;
    }
    running.current = true;
    setPending(true);
    setWaitingOn(null);
    setFailure(null);
    try {
      const came = await onRetry(member.id);
      write.succeeded();
      setWaitingOn(came ? null : latest.current);
    } catch (reason: unknown) {
      write.failed(reason);
      setFailure(firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT));
    } finally {
      running.current = false;
      setPending(false);
    }
  }

  return (
    <div className="member-hold-retry">
      <p className="hint" id={`${id}-hint`}>
        The agent tries again by itself at that time. Click Retry to try now.
      </p>
      <button
        type="button"
        className="member-retry"
        aria-label={`${busy ? "Retrying…" : "Retry"} ${member.name}`}
        aria-disabled={busy || actionsOff.off}
        aria-describedby={joinIds(`${id}-hint`, actionsOff.noteId)}
        onClick={() => void retry()}
      >
        {busy ? "Retrying…" : "Retry"}
      </button>
      <ActionsOffNote state={actionsOff} />
      {failure !== null && (
        <p className="field-error" role="alert">
          Retry failed:{" "}
          <span className="members-untrusted" dir="auto">
            {failure}
          </span>
        </p>
      )}
    </div>
  );
}
