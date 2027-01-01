// The facts that the texts of the dialog need (docs/design-updater.md,
// section 9.2). This file is the one adapter for them.
//
// - `system`, `UpdateOffer.path` and `Broken.previousApp`: fields of the
//   core (U5, section 4.1).
// - `remote`: the state of remote access (phone issue 2.2; `useRemoteState`):
//   `on`, `off` or `unknown`. `get_remote_access` gives it at the start and
//   at each `core://resync`; each `remote://changed` gives it in its payload,
//   with no read. The core enforces
//   the rule of section 7.6 itself (issue #604): the update service reads
//   the same handle of remote access, and refuses `confirm_update(when_idle)`
//   while remote access is on or starting. The dialog follows the rule: it
//   offers "Restart when they finish" only when the state is known `off`.
// - `adHocSignature`: `UpdateStatus.adHocSignature` of the core, which reads
//   it from the code signature of its own program (issue #604). Absent
//   (not macOS, or not known): `false`, so the dialog shows the general
//   sentence of the row, which is true in each case.
// - `appName`: the product name from `app_info` (`productName` of
//   `tauri.conf.json`), for "move AI Chatrooms to the Applications folder".

import { useEffect, useState } from "react";
import type { RemoteAccessView } from "../../bindings/RemoteAccessView";
import type { UpdateOffer } from "../../bindings/UpdateOffer";
import type { UpdatePhase } from "../../bindings/UpdatePhase";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import type { UpdateSystem } from "../../bindings/UpdateSystem";
import { getRemoteAccess } from "../../core/commands";
import { type CoreEvent, EVENTS, onCoreEvent } from "../../core/events";

export type { UpdateSystem };

/**
 * The state of remote access for the dialog (section 7.6): `on` is the
 * state `on` or `starting` of the core, `off` each other state of the core,
 * and `unknown` before the first answer or after a failed first read.
 */
export type RemoteKnown = "on" | "off" | "unknown";

export type UpdateFacts = {
  system: UpdateSystem;
  appName: string;
  /** The state of remote access (section 7.6). */
  remote: RemoteKnown;
  /** The macOS app has the ad-hoc signature (from the core, `UpdateStatus.adHocSignature`). */
  adHocSignature: boolean;
};

/** The system of this computer, from the core. With no status: "other". */
export function systemOf(status: UpdateStatus | null): UpdateSystem {
  return status?.system ?? "other";
}

/**
 * The path of the app for the rows `NoWriteAccess`, `SharedPlace` and
 * `AppImageMissing`, or `null`. The core gives it only for these rows.
 */
export function offerPath(offer: UpdateOffer): string | null {
  return offer.path;
}

/**
 * The path of the earlier app in `Broken`, or `null`. The UI reads no path
 * from `text`: the text is for the log.
 */
export function previousAppOf(phase: Extract<UpdatePhase, { kind: "broken" }>): string | null {
  return phase.previousApp;
}

/** Remote access is `on` or `starting` (section 7.6). */
export function remoteOnOf(view: RemoteAccessView | null | undefined): boolean {
  const kind = view?.state.kind;
  return kind === "on" || kind === "starting";
}

/** Where the state of remote access comes from. The tests give a fake. */
export type RemoteSource = {
  read(): Promise<RemoteAccessView>;
  /**
   * Calls `changed` at each `remote://changed`, with the view of its
   * payload, and at each `core://resync`, with no view (then read again).
   */
  listen(changed: (view?: RemoteAccessView) => void): Promise<() => void>;
};

/**
 * The events after which the state of remote access is read again: only
 * `core://resync`. A `remote://changed` holds the view in its payload, so
 * it needs no read (`remoteChangeOf`).
 */
export function readsRemoteAgain(name: string): boolean {
  return name === EVENTS.coreResync;
}

/**
 * What an event of the core tells about remote access: the view of
 * `remote://changed` (its payload is the whole view, review of PR #627,
 * P3-4, so a failed read cannot keep an old state), "read" at
 * `core://resync`, else `null`.
 */
export function remoteChangeOf(event: CoreEvent): RemoteAccessView | "read" | null {
  if (event.name === EVENTS.remoteChanged) return event.payload;
  if (readsRemoteAgain(event.name)) return "read";
  return null;
}

export const remoteSource: RemoteSource = {
  read: getRemoteAccess,
  listen: (changed) =>
    onCoreEvent((event) => {
      const change = remoteChangeOf(event);
      if (change === "read") changed();
      else if (change !== null) changed(change);
    }),
};

/**
 * The state of remote access from the core: `on`, `off` or `unknown`. It is
 * `unknown` before the first answer, after a failed first read, and with
 * `enabled` false (a window that cannot run `get_remote_access`). A later
 * failed read keeps the last known value (issue #598). A `remote://changed`
 * gives the view of its payload with no read; a `core://resync` reads again. The dialog offers
 * "Restart when they finish" only for `off` (section 7.6); the core refuses
 * it anyway while remote access is on or starting (issue #604).
 */
export function useRemoteState(enabled: boolean, source: RemoteSource = remoteSource): RemoteKnown {
  const [state, setState] = useState<RemoteKnown>("unknown");
  useEffect(() => {
    setState("unknown");
    if (!enabled) return;
    let live = true;
    let count = 0;
    let unlisten: (() => void) | null = null;
    const changed = (view?: RemoteAccessView) => {
      if (view === undefined) {
        read();
        return;
      }
      if (!live) return;
      // The view of the event is newer than each read that runs.
      ++count;
      setState(remoteOnOf(view) ? "on" : "off");
    };
    const read = () => {
      const mine = ++count;
      source.read().then(
        (view) => {
          if (!live || mine !== count) return;
          setState(remoteOnOf(view) ? "on" : "off");
        },
        () => {
          // A failed read changes nothing: before the first answer the
          // state stays `unknown`, after it the last known value stays.
        },
      );
    };
    // Listen first, then read (the rule at the top of `events.rs`): the
    // first read starts when the listen call ends, so no change between
    // the read and the listener is lost. A failed listen still reads.
    source.listen(changed).then(
      (stop) => {
        if (live) unlisten = stop;
        else stop();
        if (live) read();
      },
      () => {
        // With no events, the first read still gives the state.
        if (live) read();
      },
    );
    return () => {
      live = false;
      unlisten?.();
    };
  }, [enabled, source]);
  return state;
}

/** The facts of this window. */
export function currentFacts(
  status: UpdateStatus | null,
  appName: string,
  remote: RemoteKnown = "unknown",
): UpdateFacts {
  return {
    system: systemOf(status),
    appName,
    remote,
    adHocSignature: status?.adHocSignature === true,
  };
}
