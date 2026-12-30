// The facts that the texts of the dialog need (docs/design-updater.md,
// section 9.2). This file is the one adapter for them.
//
// - `system`, `UpdateOffer.path` and `Broken.previousApp`: fields of the
//   core (U5, section 4.1).
// - `remoteOn`: the state of remote access from `get_remote_access`, read at
//   the start, at each `remote://changed` and at each `core://resync` (phone
//   issue 2.2; `useRemoteOn`). Today this fact is the only guard of section
//   7.6: the core gives the update service a stand-in that is always off, so
//   it does not refuse `confirm_update(when_idle)`. Issue #604 connects the
//   real remote access to the update service.
// - `adHocSignature`: no fact of the core gives it yet, so it is `false`.
// - `appName`: the product name from `app_info` (`productName` of
//   `tauri.conf.json`), for "move AI Chatrooms to the Applications folder".

import { useEffect, useState } from "react";
import type { RemoteAccessView } from "../../bindings/RemoteAccessView";
import type { UpdateOffer } from "../../bindings/UpdateOffer";
import type { UpdatePhase } from "../../bindings/UpdatePhase";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import type { UpdateSystem } from "../../bindings/UpdateSystem";
import { getRemoteAccess } from "../../core/commands";
import { EVENTS, onCoreEvent } from "../../core/events";

export type { UpdateSystem };

export type UpdateFacts = {
  system: UpdateSystem;
  appName: string;
  /** Remote access is `on` or `starting` (section 7.6). */
  remoteOn: boolean;
  /** The macOS app has the ad-hoc signature (a value that the release build sets). */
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
  /** Calls `changed` at each `remote://changed` and `core://resync`. */
  listen(changed: () => void): Promise<() => void>;
};

/** The events after which the state of remote access is read again. */
export function readsRemoteAgain(name: string): boolean {
  return name === EVENTS.remoteChanged || name === EVENTS.coreResync;
}

export const remoteSource: RemoteSource = {
  read: getRemoteAccess,
  listen: (changed) =>
    onCoreEvent((event) => {
      if (readsRemoteAgain(event.name)) changed();
    }),
};

/**
 * Remote access is on or starting, from the core. With `enabled` false (a
 * window that cannot run `get_remote_access`), or before the first answer,
 * it is `false`. When the first read fails, it is `true`: the safe side,
 * because the dialog then offers no "Restart when they finish" (section
 * 7.6), and the core does not refuse it yet (issue #604). A later failed
 * read keeps the last value.
 */
export function useRemoteOn(enabled: boolean, source: RemoteSource = remoteSource): boolean {
  const [on, setOn] = useState(false);
  useEffect(() => {
    if (!enabled) {
      setOn(false);
      return;
    }
    let live = true;
    let count = 0;
    let answered = false;
    let unlisten: (() => void) | null = null;
    const read = () => {
      const mine = ++count;
      source.read().then(
        (view) => {
          if (!live || mine !== count) return;
          answered = true;
          setOn(remoteOnOf(view));
        },
        () => {
          // The first read failed: the safe side. Else keep the last value.
          if (live && mine === count && !answered) setOn(true);
        },
      );
    };
    source.listen(read).then(
      (stop) => {
        if (live) unlisten = stop;
        else stop();
      },
      () => {
        // With no events, the first read still gives the state.
      },
    );
    read();
    return () => {
      live = false;
      unlisten?.();
    };
  }, [enabled, source]);
  return on;
}

/** The facts of this window. */
export function currentFacts(
  status: UpdateStatus | null,
  appName: string,
  remoteOn = false,
): UpdateFacts {
  return {
    system: systemOf(status),
    appName,
    remoteOn,
    // No fact of the core gives the ad-hoc signature yet.
    adHocSignature: false,
  };
}
