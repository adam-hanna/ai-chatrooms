// What the shell keeps about a link that is not connected (docs/design-phone.md,
// sections 9.5 and 12; phone issue 4.1, review of PR #626, P1-A).
//
// The client sets the link to `connecting` at the start of each try, and to
// `retrying` or `stopped` after it (`run` in `src-tauri/remote/src/client.rs`):
// so a computer that does not answer gives `connecting`, `retrying
// (unreachable)`, `connecting`, ... at least each 30 s. The memory runs
// through each `connecting`: it keeps the last reason, the time from which
// that reason holds. Only
// `connected` and another reason change it. So the sentence and the buttons
// stay in their place during a try, and the 2 minutes of design 9.5 can pass.

import type { LinkState } from "../../bindings/LinkState";
import type { Reason } from "../../bindings/Reason";

export type LinkMemory = {
  /** The reason of the last failed try, or `null` before the first one. */
  reason: Reason | null;
  /** The last try stopped (`stopped`): the phone does not try again by itself. */
  stopped: boolean;
  /** The time (ms) from which `reason` holds. */
  since: number | null;
};

export const NO_MEMORY: LinkMemory = { reason: null, stopped: false, since: null };

function sameReason(a: Reason, b: Reason): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

/** The memory after the link state `link`, at the time `now`. */
export function nextMemory(memory: LinkMemory, link: LinkState | null, now: number): LinkMemory {
  if (link === null || link.kind === "connecting") return memory;
  if (link.kind === "connected") return NO_MEMORY;
  const same = memory.reason !== null && sameReason(memory.reason, link.reason);
  const stopped = link.kind === "stopped";
  // Nothing changed: the same object, so that a render does not loop.
  if (same && memory.stopped === stopped) return memory;
  return {
    reason: link.reason,
    stopped,
    since: same ? memory.since : now,
  };
}

/**
 * Design 9.5: 2 minutes in which the computer did not answer. The phone
 * often did not see the close for an update (it was locked or in the
 * background), so no other condition applies (review of PR #626, P2-C). A
 * phone with no network has another reason, so it gets no hint. The time
 * from which the hint shows, or `null` when it does not apply.
 */
export function hintFrom(memory: LinkMemory, afterMs: number): number | null {
  if (memory.reason?.kind !== "unreachable" || memory.since === null) {
    return null;
  }
  return memory.since + afterMs;
}
