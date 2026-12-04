import { type JSX, memo, type RefObject, useId, useLayoutEffect, useRef, useState } from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { toCoreError } from "../../core/errors";
import type { MemberActivity } from "../../state/reducer";
import { AgentFullAutoBadge } from "./AgentFullAutoBadge";
import {
  activityLine,
  ERROR_TEXT_LIMIT,
  effortLabel,
  errorHint,
  firstChars,
  modelLabel,
  routeLabel,
  stateLabel,
  stateTone,
} from "./memberText";

export type MemberCardProps = {
  member: MemberView;
  /** The status of the provider of the member. `undefined` when the panel has none. */
  provider: ProviderStatus | undefined;
  /** The live activity of the member. `undefined` when no event arrived. */
  activity: MemberActivity | undefined;
  onRetry: (memberId: string) => Promise<void>;
};

/**
 * The card of one agent (PRD 11.4, the parts of M1). It shows the `MemberView`
 * that the core sent and computes no state.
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
  const nameId = useId();
  const card = useRef<HTMLElement>(null);
  const tone = stateTone(member.state);
  const route = routeLabel(member.route);
  const line = member.state === "running" ? activityLine(activity) : null;
  const providerName = provider?.displayName ?? member.provider ?? "Unknown";

  return (
    // The card takes the focus when its Retry button goes away (see
    // `MemberErrorPart`), so that the keyboard focus is not lost.
    <article
      ref={card}
      className={`member-card member-card-${tone}`}
      aria-labelledby={nameId}
      tabIndex={-1}
    >
      {/* The flags come first, on their own line: a long name or a long
          activity text cannot push them out of the card. */}
      <div className="member-flags">
        {member.permissionPreset === "full_auto" && <AgentFullAutoBadge />}
        <span className={`member-state member-state-${tone}`}>
          <span className="member-state-mark" aria-hidden="true" />
          <span className="members-sr-only">State: </span>
          {stateLabel(member.state)}
        </span>
      </div>
      <h3 id={nameId} className="member-name members-untrusted" dir="auto">
        {member.name}
      </h3>
      {member.role.length > 0 && (
        <p className="member-role members-untrusted" dir="auto">
          {member.role}
        </p>
      )}
      <dl className="member-facts">
        <div>
          <dt>Provider</dt>
          <dd className="members-untrusted" dir="auto">
            {providerName}
          </dd>
        </div>
        <div>
          <dt>Model</dt>
          <dd className="members-untrusted" dir="auto">
            {modelLabel(member.model)}
          </dd>
        </div>
        <div>
          <dt>Effort</dt>
          <dd>{effortLabel(member.effort)}</dd>
        </div>
        {route !== null && (
          <div>
            <dt>Route</dt>
            <dd>
              <span className={route.warning ? "badge badge-warning" : "member-route"}>
                {route.text}
              </span>
            </dd>
          </div>
        )}
        {member.pendingDeliveries > 0 && (
          <div>
            <dt>Pending deliveries</dt>
            <dd>{member.pendingDeliveries}</dd>
          </div>
        )}
      </dl>
      {line !== null && (
        <p className="member-activity">
          <span className="member-activity-label">{line.kind === "tool" ? "Tool:" : "Now:"}</span>{" "}
          <span className="members-untrusted" dir="auto">
            {line.text}
          </span>
        </p>
      )}
      {member.state === "error" && (
        <MemberErrorPart member={member} provider={provider} onRetry={props.onRetry} card={card} />
      )}
    </article>
  );
});

/**
 * The error of a member in the state `error`, with Retry (design 7, "What the
 * UI shows"). The part exists only in that state, so its local state (the
 * running Retry and its error) starts again at each new error.
 */
function MemberErrorPart(props: {
  member: MemberView;
  provider: ProviderStatus | undefined;
  onRetry: (memberId: string) => Promise<void>;
  card: RefObject<HTMLElement | null>;
}): JSX.Element {
  const { member, provider, onRetry, card } = props;
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  // The ref blocks a second call before React renders the disabled button.
  const running = useRef(false);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const error = member.error;
  const message =
    error === null || error.message.trim().length === 0
      ? "The agent stopped with an error."
      : firstChars(error.message, ERROR_TEXT_LIMIT);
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

  async function retry(): Promise<void> {
    if (running.current) {
      return;
    }
    running.current = true;
    setBusy(true);
    setFailure(null);
    try {
      await onRetry(member.id);
    } catch (reason: unknown) {
      setFailure(toCoreError(reason).message);
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  return (
    <div className="member-error" ref={root}>
      <p className="member-error-message members-untrusted" dir="auto">
        {message}
      </p>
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
          keyboard focus. The click does nothing while the call runs. The
          name holds the agent name, because each card can have a Retry. */}
      <button
        type="button"
        className="member-retry"
        aria-label={`${busy ? "Retrying…" : "Retry"} ${member.name}`}
        aria-disabled={busy}
        aria-describedby={`${id}-hint`}
        onClick={() => void retry()}
      >
        {busy ? "Retrying…" : "Retry"}
      </button>
      {failure !== null && (
        <p className="field-error" role="alert">
          Retry failed:{" "}
          <span className="members-untrusted" dir="auto">
            {firstChars(failure, ERROR_TEXT_LIMIT)}
          </span>
        </p>
      )}
    </div>
  );
}
