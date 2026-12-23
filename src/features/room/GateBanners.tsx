// The banners of the gate above the timeline (docs/design-m5.md, sections
// 15.3 and 17): a room with no moderator, and a moderator that cannot run.
// They name the state that the core sent. They decide nothing.

import { type JSX, type RefObject, useRef, useState } from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { holdText, stateLabel } from "../members/memberText";

/** The banner of a room with no moderator (design-m5 15.3). */
export const NO_MODERATOR_BANNER =
  "This room has no moderator. Messages between agents wait until you add one. You can deliver a waiting message yourself.";

/** The first sentence of the banner of a moderator that cannot run. */
export const MODERATOR_CANNOT_RUN = "The moderator cannot run now.";

/**
 * The count of the banner of a moderator that cannot run. The design gives
 * the plural form only; the singular is a text of issue 3.3.
 */
export function waitingAgentsText(count: number): string {
  return count === 1 ? "1 message between agents waits." : `${count} messages between agents wait.`;
}

/** The states in which the moderator cannot run (design-m5 15.3). */
const CANNOT_RUN: readonly MemberView["state"][] = ["error", "held", "stopped"];

/**
 * Which banner the room shows, or `null`. A closed room shows none. A
 * moderator that is held only because the user paused the room shows no
 * banner: the head of the room shows the pause (design-m5 15.3, a decision
 * of the orchestrator in the review of PR #411).
 */
export function gateBanner(
  room: Pick<RoomSummary, "state" | "hasModerator" | "waiting" | "pauseReason">,
  moderator: MemberView | null,
): "no_moderator" | "cannot_run" | null {
  if (room.state === "closed") {
    return null;
  }
  if (!room.hasModerator) {
    return "no_moderator";
  }
  if (moderator === null || !CANNOT_RUN.includes(moderator.state) || room.waiting === 0) {
    return null;
  }
  const pausedByUser =
    moderator.state === "held" &&
    moderator.hold?.reason === "room_paused" &&
    room.state === "paused" &&
    room.pauseReason === "human";
  return pausedByUser ? null : "cannot_run";
}

/** The banner of a room with no moderator, with "Add moderator". */
export function NoModeratorBanner(props: {
  onAdd: () => void;
  buttonRef: RefObject<HTMLButtonElement | null>;
}): JSX.Element {
  return (
    // biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus (WCAG 2.1.1).
    <section className="notice room-gate-banner" aria-label="No moderator" tabIndex={0}>
      <p className="room-gate-banner-text">{NO_MODERATOR_BANNER}</p>
      <button type="button" ref={props.buttonRef} aria-haspopup="dialog" onClick={props.onAdd}>
        Add moderator
      </button>
    </section>
  );
}

/**
 * The banner of a moderator that cannot run, with the state text of its
 * card. For `error` it has the Retry of the card: the same call
 * (`onRetry` of the member). While the call runs, Retry is disabled, and
 * one click sends one call.
 */
export function ModeratorBanner(props: {
  moderator: MemberView;
  waiting: number;
  /** The turn limit of the moderator, for the text of a hold. */
  turnLimit: number | null;
  onRetry: (memberId: string) => Promise<void>;
}): JSX.Element {
  const { moderator } = props;
  const [busy, setBusy] = useState(false);
  const running = useRef(false);
  const [error, setError] = useState<string | null>(null);
  const state =
    moderator.state === "held"
      ? holdText(moderator.hold, props.turnLimit)
      : stateLabel(moderator.state);

  async function retry(): Promise<void> {
    if (running.current) {
      return;
    }
    running.current = true;
    setBusy(true);
    setError(null);
    try {
      await props.onRetry(moderator.id);
    } catch (reason: unknown) {
      setError(errorText(toCoreError(reason)));
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  return (
    // biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus (WCAG 2.1.1).
    <section className="notice room-gate-banner" aria-label="The moderator cannot run" tabIndex={0}>
      <p className="room-gate-banner-text">
        {MODERATOR_CANNOT_RUN} {waitingAgentsText(props.waiting)}{" "}
        <span className="room-gate-banner-state">
          <span className="room-sr-only">State: </span>
          {state}
        </span>
      </p>
      {moderator.state === "error" && (
        <button type="button" aria-busy={busy} disabled={busy} onClick={() => void retry()}>
          {busy ? "Retrying…" : "Retry"}
        </button>
      )}
      {error !== null && (
        <p className="field-error room-gate-banner-error" role="alert">
          Retry failed: {error}
        </p>
      )}
    </section>
  );
}
