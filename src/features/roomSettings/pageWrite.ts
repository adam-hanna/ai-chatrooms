// The rule of Back for a write in a page of the phone (docs/design-phone.md,
// section 14.1; phone issue 3.3). Back never traps the user: each busy page
// has a time limit or leaves.
//
// A change on the phone has no time limit of its own (design 7.4: "a change
// with no answer while the connection is alive: no limit"). The forms of
// issue 3.3 (the wizard, the agent forms, the members, the room settings,
// the settings groups, the templates, the trust) give each of their writes
// the time limit of the composer: the page and the dialog of the write
// refuse Back for at most `PAGE_WRITE_LIMIT_MS`, and the shell shows the
// reason after each refused Back. After the limit, the write goes on, its
// form stays locked (no second send), Back works again, and the form says
// that the outcome is not known. A failure that comes after the user left
// does not show; the form says so before the user leaves.
//
// On the desktop (no page guard) the hook changes nothing: `holding` is the
// same as `running`, with no time limit, as before.

import { useEffect, useState } from "react";
import { platform } from "../../core/platform";
import { usePageBusy } from "./Modal";

/** The time after which a write of a form stops to keep its page (as the composer: 30 s). */
export const PAGE_WRITE_LIMIT_MS = 30_000;

/** The line of a form after the time limit of its write. */
export const PAGE_WRITE_LATE_TEXT =
  "The computer has not answered in 30 seconds. The change can be done or not. Back works now; look again later.";

/** The phone: the reason that the shell shows after a refused Back. */
export function pageWriteReason(what: string): string {
  return `${what} Back works when it ends, or after 30 seconds.`;
}

/**
 * Tells the page of the phone that a write runs while `running`, for at most
 * `PAGE_WRITE_LIMIT_MS`. Gives `holding`: use it as `busy` of the `Modal` of
 * the write, so that the back gesture closes the dialog after the limit too.
 * `late` is `true` after the limit while the write still runs.
 *
 * On the desktop `holding` is `running` and `late` stays `false`.
 */
export function usePageWrite(
  running: boolean,
  reason: string,
): { holding: boolean; late: boolean } {
  const phone = platform.form === "phone";
  const [late, setLate] = useState(false);
  useEffect(() => {
    setLate(false);
    if (!running || !phone) return;
    const timer = setTimeout(() => setLate(true), PAGE_WRITE_LIMIT_MS);
    return () => clearTimeout(timer);
  }, [running, phone]);
  const holding = running && !(phone && late);
  usePageBusy(holding, reason);
  return { holding, late: phone && running && late };
}
