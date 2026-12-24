// The context meter and the context actions of a member card (PRD 11.4;
// docs/design-m3.md, sections 8.1, 8.2, 10 and 13.4).
//
// Pure functions. They compute no state of a member: they name the values
// that the core sent (`MemberView.context`, `queued`, `state`, `hold`) and
// the capabilities of its provider (`ProviderStatus.capabilities`). The core
// is the authority: a button that shows can still be refused, and the card
// then shows the text of the refusal.

import type { CapabilityView } from "../../bindings/CapabilityView";
import type { MemberView } from "../../bindings/MemberView";
import type { QueuedContext } from "../../bindings/QueuedContext";

/**
 * A count of tokens as a short text: "950", "1.5k", "182k", "1.2M". The
 * timeline uses the same form ("182k → 41k tokens", section 13.4).
 */
export function tokensText(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens < 0) {
    return "?";
  }
  if (tokens < 1000) {
    return String(Math.round(tokens));
  }
  if (tokens < 10_000) {
    return `${trimZero((tokens / 1000).toFixed(1))}k`;
  }
  if (tokens < 1_000_000) {
    return `${Math.round(tokens / 1000)}k`;
  }
  return `${trimZero((tokens / 1_000_000).toFixed(1))}M`;
}

function trimZero(text: string): string {
  return text.endsWith(".0") ? text.slice(0, -2) : text;
}

/** The meter of one agent, as the card shows it. */
export type MeterView =
  /** No report, or the provider does not report its context. */
  | { kind: "not_reported" }
  /** Tokens with no window: no percent (section 8.1). */
  | { kind: "tokens"; tokens: number; stale: boolean }
  | { kind: "percent"; tokens: number; window: number; percent: number; stale: boolean };

/**
 * The meter of a member. `capabilities` is `null` when the panel does not
 * know the provider (the read of the providers failed). Then the meter
 * shows the report that the core sent, because the core sends a report
 * only when the driver gave one.
 */
export function meterView(member: MemberView, capabilities: CapabilityView | null): MeterView {
  const report = member.context;
  if (report === null || capabilities?.contextUsage === false) {
    return { kind: "not_reported" };
  }
  const window = report.window;
  if (window === null || !Number.isFinite(window) || window <= 0) {
    return { kind: "tokens", tokens: report.tokens, stale: report.stale };
  }
  return {
    kind: "percent",
    tokens: report.tokens,
    window,
    percent: Math.round((report.tokens * 100) / window),
    stale: report.stale,
  };
}

/**
 * The main line of the meter. A stale value (a compaction came after it,
 * section 8.1) is the value from before the compaction: the text says so,
 * so that it does not look like the current value (issue #458).
 */
export function meterText(view: MeterView): string {
  switch (view.kind) {
    case "not_reported":
      return "Not reported";
    case "tokens":
      return view.stale
        ? `Compacted. Was ${tokensText(view.tokens)} tokens.`
        : `${tokensText(view.tokens)} tokens`;
    case "percent":
      return view.stale
        ? `Compacted. Was ${view.percent}% (${tokensText(view.tokens)} tokens).`
        : `${view.percent}% (${tokensText(view.tokens)} of ${tokensText(view.window)} tokens)`;
    default:
      return notInBindings(view, "Not reported");
  }
}

/**
 * The second line of a stale meter. The new value comes with the next
 * report of the agent: for a requested compaction at once or with the next
 * turn, and for a compaction in a turn with the end of that turn or its next
 * model request, by provider (PRD 8.4).
 */
export const STALE_NOTE = "The new value comes with the next report of the agent.";

/** The meter shows a value from before a compaction. */
export function meterStale(view: MeterView): boolean {
  return view.kind !== "not_reported" && view.stale;
}

/** The label of a queued request. */
export function queuedLabel(queued: QueuedContext): string {
  switch (queued) {
    case "compact":
      return "Compaction queued";
    case "restart":
      return "Restart with handoff queued";
    default:
      return notInBindings(queued, "Request queued");
  }
}

/**
 * When a queued request runs, as a short text, or `null`. A request runs at
 * the next step of the member to `idle` (section 8.2). A held member runs a
 * request of the human at once (decision 12), so a request that stays queued
 * in `held` waits: "runs when the room resumes" for a paused room.
 */
export function queuedWhen(member: MemberView): string | null {
  switch (member.state) {
    case "running":
    case "needs_approval":
      return "runs after the current turn";
    case "held":
      switch (member.hold?.reason) {
        case "room_paused":
          return "runs when the room resumes";
        case "rate_limited":
          return "runs after the rate limit";
        default:
          return "runs when the agent is ready";
      }
    case "starting":
      return "runs when the agent is ready";
    default:
      return null;
  }
}

/** The actions of the card that the core can take now. */
export type ContextActions = {
  compact: boolean;
  /** Restart with handoff. */
  restart: boolean;
  stopTurn: boolean;
  startFresh: boolean;
  edit: boolean;
};

/**
 * The states in which the supervisor takes a request for the context. A
 * compaction step or a handoff runs in `compacting`, and a request in
 * `starting`, `error` or `stopped` is for a session that is not ready.
 */
const CONTEXT_STATES = new Set<string>(["idle", "running", "needs_approval", "held"]);

/**
 * Which actions show on the card of an active agent (section 13.4). Each
 * action shows only when the capability is on and in the states where the
 * core takes it. `capabilities` is `null` when the panel does not know the
 * provider: then no action that needs a capability shows.
 *
 * - Compact: `capabilities.compact`. With no compaction, the core makes a
 *   restart of the request (PRD 8.4), so Restart with handoff covers it.
 * - Restart with handoff: no capability (a turn of the agent writes the note).
 * - Stop turn: `capabilities.interrupt`, in `running` and `needs_approval`
 *   (section 10.2; decision 13: the core denies each open request first).
 * - Start fresh: in `error` (section 9.4).
 * - Edit: an active agent of a room that is not closed (section 10.1).
 *
 * A closed room has no running member: only Open transcript stays.
 */
export function contextActions(
  member: MemberView,
  capabilities: CapabilityView | null,
  roomClosed: boolean,
): ContextActions {
  const none = { compact: false, restart: false, stopTurn: false, startFresh: false, edit: false };
  if (roomClosed || member.removed || member.kind !== "agent") {
    return none;
  }
  const contextState = CONTEXT_STATES.has(member.state);
  return {
    compact: contextState && capabilities?.compact === true,
    restart: contextState,
    stopTurn:
      (member.state === "running" || member.state === "needs_approval") &&
      capabilities?.interrupt === true,
    startFresh: member.state === "error",
    edit: true,
  };
}

/**
 * The note of the Compact dialog for a provider that takes no keep text
 * (`compactKeep: false`, section 8.3 step 2).
 */
export const KEEP_NOTE =
  "This CLI takes no keep text with a compaction. The app gives your text to the agent with its next turn.";

/** Gives the fallback for a value that the type says cannot occur. */
function notInBindings<T>(_value: never, fallback: T): T {
  return fallback;
}
