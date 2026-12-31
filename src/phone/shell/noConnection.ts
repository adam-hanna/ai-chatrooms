// When "each action is off" starts on the phone (docs/design-phone.md,
// section 12; issue #632). The shell gives the result to the shared screens
// through `ActionsOffContext`.
//
// The rule: a link that stopped turns the actions off at once (no try runs).
// A link that tries again (`connecting`, `retrying`) turns them off only
// after `ACTIONS_OFF_DELAY_MS`, so that a link that comes back in about a
// second does not make the buttons flicker. A tap in that short time gets
// the error of the client at once ("The phone is not connected to the
// computer."): the client never sends a change with no session. A link
// that is connected again turns them on at once.

import { useEffect, useState } from "react";
import type { LinkState } from "../../bindings/LinkState";

/** The time that a link that tries again has before the actions go off. */
export const ACTIONS_OFF_DELAY_MS = 1_500;

/**
 * `true` while the actions are off. `shown`: the app shows (after a first
 * connection to the open computer); with no app, nothing is off.
 */
export function useActionsOffState(link: LinkState | null, shown: boolean): boolean {
  const down = shown && link?.kind !== "connected";
  const stopped = down && link?.kind === "stopped";
  const [late, setLate] = useState(false);
  useEffect(() => {
    if (!down) {
      setLate(false);
      return;
    }
    const timer = setTimeout(() => setLate(true), ACTIONS_OFF_DELAY_MS);
    return () => clearTimeout(timer);
  }, [down]);
  return stopped || (down && late);
}
