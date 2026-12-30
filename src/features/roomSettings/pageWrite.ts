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
// that the outcome is not known. A failure that comes after the form went
// (the user left its page or dialog) shows as a notice of the shell that
// names the item (`LateFailureContext`; review of PR #608, decision 1).
//
// On the desktop (no page guard) the hook changes nothing: `holding` is the
// same as `running`, with no time limit, as before.

import { createContext, useCallback, useContext, useEffect, useRef, useState } from "react";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { usePageBusy } from "./Modal";

/** The failure of a write that ended after its form went. */
export type LateFailure = {
  /** One notice for each key: a later failure of the same item replaces it. */
  key: string;
  text: string;
  /** The room of the item: its notice goes with the room, and Open shows it. */
  roomId: string | null;
  /** The number of the write (`usePageWrite`): a later write that succeeded wins. */
  started?: number | undefined;
};

/** The notices of the phone shell for late failures. `null`: the desktop and most tests. */
export const LateFailureContext = createContext<{
  report(failure: LateFailure): void;
  /** A new write of the item: its old notice no longer applies. */
  clear(key: string): void;
  /**
   * A write of the item that started as number `started` succeeded: the
   * notice of an older write of the item goes, and a failure of an older
   * write that comes later gives no notice (review of PR #608, P3).
   */
  succeeded(key: string, started: number): void;
} | null>(null);

/** The item of a write, for its notice after a late failure. */
export type PageWriteItem = {
  key: string;
  /** The sentence before the reason, for example "The agent Ada was not removed". */
  what: string;
  roomId?: string | null | undefined;
};

/** The number of the last write that started, for the order of the writes of one item. */
let lastWrite = 0;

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
 *
 * With `item`, call `failed` with the error of the write: when the form went
 * (the user left it after the limit), the shell shows one notice that names
 * the item, until OK, Open, a new write of the item or the end of its room.
 * A new write of the item takes its old notice away. Call `succeeded` when
 * the write succeeded: a failure of an older write of the item then gives
 * no notice, so that no notice says the opposite of the later write.
 *
 * The root rule (review of PR #608, P1-C): a write that ends after the user
 * left its form may change only what belongs to that form. It never closes,
 * replaces or fills another form, page or dialog, and it never moves the
 * focus. Call `leave` when the user closes the form of the write after the
 * limit while the component stays (a question of a card, a sheet). `gone`
 * is then `true`, as it is after the form unmounts, until the next write
 * starts: check it before each close, step change or focus move that comes
 * after the `await`.
 */
export function usePageWrite(
  running: boolean,
  reason: string,
  item?: PageWriteItem,
): {
  holding: boolean;
  late: boolean;
  failed: (reason: unknown) => void;
  /**
   * The form went: it unmounted, or the user left it (`leave`). Do not close,
   * replace or focus anything after the write then.
   */
  gone: () => boolean;
  /** The user closed the form of the write after the limit; the component stays. */
  leave: () => void;
  /** The write succeeded (see above). */
  succeeded: () => void;
} {
  const phone = platform.form === "phone";
  const notices = useContext(LateFailureContext);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  // The user left the form of the running write (`leave`). A new write starts clean.
  const left = useRef(false);
  useEffect(() => {
    if (running) left.current = false;
  }, [running]);
  const itemNow = useRef(item);
  itemNow.current = item;
  const key = item?.key ?? null;
  // The number of the write that runs.
  const started = useRef(0);
  useEffect(() => {
    if (running) {
      lastWrite += 1;
      started.current = lastWrite;
    }
  }, [running]);
  useEffect(() => {
    if (running && key !== null) notices?.clear(key);
  }, [running, key, notices]);
  // Call it with the error of the write (or its text). A form that still shows the write
  // shows its own error; a form that went gives the notice of the shell.
  const failed = useCallback(
    (error: unknown) => {
      const what = itemNow.current;
      if (mounted.current || what === undefined || notices === null) return;
      notices.report({
        key: what.key,
        text: `${what.what}: ${typeof error === "string" ? error : errorText(toCoreError(error))}`,
        roomId: what.roomId ?? null,
        started: started.current,
      });
    },
    [notices],
  );
  const succeeded = useCallback(() => {
    const what = itemNow.current;
    if (what !== undefined) notices?.succeeded(what.key, started.current);
  }, [notices]);
  const [late, setLate] = useState(false);
  useEffect(() => {
    setLate(false);
    if (!running || !phone) return;
    const timer = setTimeout(() => setLate(true), PAGE_WRITE_LIMIT_MS);
    return () => clearTimeout(timer);
  }, [running, phone]);
  const holding = running && !(phone && late);
  usePageBusy(holding, reason);
  const gone = useCallback(() => !mounted.current || left.current, []);
  const leave = useCallback(() => {
    left.current = true;
  }, []);
  return { holding, late: phone && running && late, failed, gone, leave, succeeded };
}
