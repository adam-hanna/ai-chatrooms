// The texts of the members panel (PRD 11.4, design 7 "What the UI shows").
//
// Each function maps one value of the core to a text. Each `switch` is
// exhaustive: a new value in `src/bindings/` fails the type check here. A value
// that this version does not know at run time (the core is newer than the UI)
// gets a safe fallback text, not a crash.
//
// These functions compute no state of a member. They only name the state that
// the core sent.

import type { CredentialState } from "../../bindings/CredentialState";
import type { Effort } from "../../bindings/Effort";
import type { Hold } from "../../bindings/Hold";
import type { MemberErrorKind } from "../../bindings/MemberErrorKind";
import type { MemberState } from "../../bindings/MemberState";
import type { ProviderInstall } from "../../bindings/ProviderInstall";
import type { Route } from "../../bindings/Route";
import { shortenHome } from "../../core/coreText";
import type { MemberActivity } from "../../state/reducer";

/**
 * The longest activity line that a card shows. The newest characters stay.
 * The members column is 240 to 320 px wide, and 3 lines of the card hold
 * about 75 to 115 characters. The CSS also clips the line at the top, so the
 * newest text stays in view when the line is longer than 3 lines.
 */
export const ACTIVITY_LINE_LIMIT = 90;

/** The longest tool name that a card shows. */
export const TOOL_NAME_LIMIT = 80;

/** The longest error text that a card shows. */
export const ERROR_TEXT_LIMIT = 1000;

/** The longest role that a card shows. The core and the setup form do not limit it. */
export const ROLE_LIMIT = 120;

/** The longest model name that a card shows. */
export const MODEL_LIMIT = 80;

/** The longest text of an unknown enum value. */
const UNKNOWN_VALUE_LIMIT = 40;

const STATE_LABELS = {
  starting: "Starting",
  idle: "Ready",
  running: "Working",
  needs_approval: "Needs approval",
  compacting: "Compacting",
  held: "Held",
  error: "Error",
  stopped: "Stopped",
} satisfies Record<MemberState, string>;

const EFFORT_LABELS = {
  low: "Low",
  medium: "Medium",
  high: "High",
  max: "Max",
} satisfies Record<Effort, string>;

/** The text for a value that is not in the bindings of this version. */
function unknownValue(value: unknown): string {
  if (typeof value === "string" && value.length > 0) {
    return value.length > UNKNOWN_VALUE_LIMIT ? `${value.slice(0, UNKNOWN_VALUE_LIMIT)}…` : value;
  }
  return "Unknown";
}

/**
 * Gives the fallback for a value that the type says cannot occur. The `never`
 * parameter makes a `switch` with a missing case fail the type check.
 */
function notInBindings<T>(_value: never, fallback: T): T {
  return fallback;
}

/** The label of a member state. */
export function stateLabel(state: MemberState): string {
  return Object.hasOwn(STATE_LABELS, state) ? STATE_LABELS[state] : unknownValue(state);
}

/** The colour group of a state. The label always says the state in text. */
export type StateTone = "neutral" | "ready" | "busy" | "attention" | "error";

export function stateTone(state: MemberState): StateTone {
  switch (state) {
    case "starting":
    case "stopped":
      return "neutral";
    case "idle":
      return "ready";
    case "running":
    case "compacting":
      return "busy";
    case "needs_approval":
    case "held":
      return "attention";
    case "error":
      return "error";
    default:
      return notInBindings(state, "neutral");
  }
}

/**
 * Tells if a change to this state is announced to a screen reader. Only the
 * states that need the user are announced. `running` and `idle` change at
 * each turn, so an announcement of each change would flood the screen reader.
 */
export function stateIsAnnounced(state: MemberState): boolean {
  switch (state) {
    case "error":
    case "needs_approval":
    case "stopped":
      return true;
    case "starting":
    case "idle":
    case "running":
    case "compacting":
    case "held":
      return false;
    default:
      return notInBindings(state, false);
  }
}

/** The label of an effort. `null` is the default of the CLI. */
export function effortLabel(effort: Effort | null): string {
  if (effort === null) {
    return "CLI default";
  }
  return Object.hasOwn(EFFORT_LABELS, effort) ? EFFORT_LABELS[effort] : unknownValue(effort);
}

/** The label of a model. `null` is the default of the CLI. */
export function modelLabel(model: string | null): string {
  return model === null || model.trim().length === 0
    ? "CLI default"
    : firstChars(model, MODEL_LIMIT);
}

/**
 * The label of the route of a session. `null` before the session is ready.
 * The UI never shows the name of a subscription plan (PRD 12).
 */
export function routeLabel(route: Route | null): { text: string; warning: boolean } | null {
  if (route === null) {
    return null;
  }
  switch (route) {
    case "subscription":
      return { text: "Subscription login", warning: false };
    case "api_key":
      return { text: "API key", warning: true };
    default:
      return notInBindings(route, { text: unknownValue(route), warning: true });
  }
}

const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
] as const;

/**
 * A wall time (Unix milliseconds) as a local clock time, "14:05". A time on
 * another day than `now` also gets the date: "Dec 11, 14:05".
 */
export function clockTime(at: number, now: Date = new Date()): string {
  const time = new Date(at);
  if (Number.isNaN(time.getTime())) {
    return "an unknown time";
  }
  const clock = `${String(time.getHours()).padStart(2, "0")}:${String(time.getMinutes()).padStart(2, "0")}`;
  const sameDay =
    time.getFullYear() === now.getFullYear() &&
    time.getMonth() === now.getMonth() &&
    time.getDate() === now.getDate();
  return sameDay ? clock : `${MONTHS[time.getMonth()]} ${time.getDate()}, ${clock}`;
}

/**
 * The text of the state `held` with its hold (docs/design-m2.md, 11.4).
 * `turnLimit` is the turn limit of the room (`turnsPerAgentPerHour`), `null`
 * for no limit. A hold
 * that the core did not send gives "Held".
 */
export function holdText(
  hold: Hold | null,
  turnLimit: number | null,
  now: Date = new Date(),
): string {
  if (hold === null) {
    return STATE_LABELS.held;
  }
  const until = hold.until === null ? null : clockTime(hold.until, now);
  switch (hold.reason) {
    case "room_paused":
      return "Held: room paused";
    case "room_busy":
      return "Waiting for a turn slot";
    case "turn_limit": {
      // Issue #447: with no limit (`null`, a limit that the user just
      // turned off), the text names no count.
      const limit = turnLimit === null ? "the turn limit" : `${turnLimit} turns in an hour`;
      return until === null ? `Held: ${limit}` : `Held until ${until}: ${limit}`;
    }
    case "rate_limited":
      // `until` is the time of the next try (the later of the reset and the
      // backoff, docs/design-m2.md 6.2), not the reset itself.
      return until === null ? "Rate limited" : `Rate limited, next try at ${until}`;
    case "app_update":
      // The updater holds new turns until the restart (docs/design-updater.md,
      // sections 7.1 and 9.2).
      return "Held: the app updates";
    default:
      return notInBindings(hold.reason, STATE_LABELS.held);
  }
}

/** What the user can do about an error of this kind. */
export function errorHint(kind: MemberErrorKind): string {
  switch (kind) {
    case "login_needed":
      return "Log in to the CLI in a terminal, then click Retry.";
    case "provider_not_found":
      return "The app did not find the CLI of this provider. Install the CLI, then click Retry.";
    case "start_check_failed":
      return "The CLI did not pass the start check. Update the CLI, then click Retry.";
    case "process_exited":
      return "The process of the agent stopped. Click Retry to start it again.";
    case "worktree_failed":
      return "The app could not make the git worktree of the agent. Correct the repository, then click Retry.";
    case "rate_limited":
      // The message of the core already says that the provider reported a
      // rate limit and that the messages wait (review of PR #256). The hint
      // adds only what to do.
      return "Wait until the limit of the provider resets, then click Retry.";
    case "session_not_found":
      // M3 (docs/design-m3.md, section 9.3): the session to adopt is gone.
      return "The CLI did not find the session. Remove the agent, or click Retry to try again.";
    case "session_busy":
      // #308 (docs/design-m3.md, section 9.3): another process of the CLI
      // still has the session open. The message of the core names the CLI.
      return "The CLI still has this session open. Close it there, wait some minutes, then click Retry.";
    case "api_key_refused":
      // #371: the message of the core says the cause (no credit, or a key
      // that the provider refused) and names the provider.
      return "Add credit at the provider, store a valid key, or log in with your subscription. Then click Retry. To stop using the key, turn off Use my API key in Settings, Providers.";
    case "working_directory_failed":
      // #471: the message of the core names the folder and the cause.
      return "Make the working directory again, or give the app access to it. Then click Retry. Or remove the agent.";
    case "other":
      return "Click Retry to try again.";
    default:
      return notInBindings(kind, "Click Retry to try again.");
  }
}

/** The label of the credential state of a provider (PRD 5 (e)). */
export function credentialLabel(state: CredentialState): string {
  switch (state) {
    case "subscription":
      return "Subscription login";
    case "login_needed":
      return "Login needed";
    case "api_key":
      return "API key only";
    case "no_credential":
      return "Not logged in";
    // M4: a stub text until issue 4.3 (docs/design-m4.md, section 6.3).
    case "other_credential":
      return "Other credential";
    case "unknown":
      return "Unknown";
    default:
      return notInBindings(state, unknownValue(state));
  }
}

/** The path and the version of an install, for the provider list. */
export function installFacts(install: ProviderInstall): { path: string; version: string | null } {
  switch (install.state) {
    case "installed":
      return {
        path: shortenHome(install.path),
        version: install.version.length > 0 ? install.version : "Unknown",
      };
    case "not_found":
      return { path: "Not found", version: null };
    case "configured_path_missing":
      return { path: `${shortenHome(install.path)} (not found)`, version: null };
    default:
      return notInBindings(install, { path: "Unknown", version: null });
  }
}

/** Cuts a text to its last `limit` characters. */
function lastChars(text: string, limit: number): string {
  return text.length > limit ? `…${text.slice(text.length - (limit - 1))}` : text;
}

/** Cuts a text to its first `limit` characters. */
export function firstChars(text: string, limit: number): string {
  return text.length > limit ? `${text.slice(0, limit - 1)}…` : text;
}

/**
 * The live activity line of a member: the tool name during a tool call, else
 * the end of the text. `null` when there is nothing to show. The text comes
 * from the agent: it is untrusted and the caller shows it as text only.
 */
export function activityLine(
  activity: MemberActivity | undefined,
): { kind: "tool"; text: string } | { kind: "text"; text: string } | null {
  if (activity === undefined) {
    return null;
  }
  const tool = activity.tool?.trim() ?? "";
  if (tool.length > 0) {
    return { kind: "tool", text: firstChars(tool, TOOL_NAME_LIMIT) };
  }
  const lines = activity.text.split(/\r\n|\r|\n/);
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    const line = lines[index]?.trim() ?? "";
    if (line.length > 0) {
      return { kind: "text", text: lastChars(line, ACTIVITY_LINE_LIMIT) };
    }
  }
  return null;
}
