// What the shell keeps about a link that is not connected (docs/design-phone.md,
// sections 9.5 and 12; phone issue 4.1, review of PR #626, P1-A).
//
// The client sets the link to `connecting` at the start of each try, and to
// `retrying` or `stopped` after it (`run` in `src-tauri/remote/src/client.rs`):
// so a computer that does not answer gives `connecting`, `retrying
// (unreachable)`, `connecting`, ... at least each 30 s. The memory runs
// through each `connecting`: it keeps the last reason, the time from which
// that reason holds, and if the computer stopped for an update. Only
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
  /** The computer stopped for an update (`stopping` with `update`) since the last connection. */
  update: boolean;
};

export const NO_MEMORY: LinkMemory = { reason: null, stopped: false, since: null, update: false };

function sameReason(a: Reason, b: Reason): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

/** The memory after the link state `link`, at the time `now`. */
export function nextMemory(memory: LinkMemory, link: LinkState | null, now: number): LinkMemory {
  if (link === null || link.kind === "connecting") return memory;
  if (link.kind === "connected") return NO_MEMORY;
  const update = memory.update || (link.reason.kind === "stopping" && link.reason.update);
  const same = memory.reason !== null && sameReason(memory.reason, link.reason);
  const stopped = link.kind === "stopped";
  // Nothing changed: the same object, so that a render does not loop.
  if (same && memory.stopped === stopped && memory.update === update) return memory;
  return {
    reason: link.reason,
    stopped,
    since: same ? memory.since : now,
    update,
  };
}

/**
 * Design 9.5: after a restart for an update, 2 minutes with no answer. The
 * time from which the hint shows, or `null` when it does not apply.
 */
export function hintFrom(memory: LinkMemory, afterMs: number): number | null {
  if (!memory.update || memory.reason?.kind !== "unreachable" || memory.since === null) {
    return null;
  }
  return memory.since + afterMs;
}
