// The facts that the texts of the dialog need (docs/design-updater.md,
// section 9.2). This file is the one adapter for them.
//
// - `system`, `UpdateOffer.path` and `Broken.previousApp`: fields of the
//   core (U5, section 4.1).
// - `remoteOn` and `adHocSignature`: phone issue 2.2 gives them. Until then,
//   remote access is off.
// - `appName`: the product name from `app_info` (`productName` of
//   `tauri.conf.json`), for "move AI Chatrooms to the Applications folder".

import type { UpdateOffer } from "../../bindings/UpdateOffer";
import type { UpdatePhase } from "../../bindings/UpdatePhase";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import type { UpdateSystem } from "../../bindings/UpdateSystem";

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

/** The facts of this window. */
export function currentFacts(status: UpdateStatus | null, appName: string): UpdateFacts {
  return {
    system: systemOf(status),
    appName,
    // TODO(phone 2.2): read remote access and the ad-hoc signature.
    remoteOn: false,
    adHocSignature: false,
  };
}
