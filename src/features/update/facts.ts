// The facts that the texts of the dialog need and that the bindings of
// `develop` do not hold yet (docs/design-updater.md, section 9.2). This file
// is the one adapter for them. Each guess and each stand-in type is here, so
// that the change after a merge of the contract is only: delete the guess and
// read the field.
//
// - `system`, `UpdateOffer.path` and `Broken.previousApp`: U5 (PR #579) adds
//   them to the bindings. Until it merges, the stand-in types below read them
//   when the core sends them; else the system is a guess from the user agent,
//   and there is no path.
// - `remoteOn` and `adHocSignature`: phone issue 2.2 gives them. Until then,
//   remote access is off.
// - `appName`: the product name from `app_info` (`productName` of
//   `tauri.conf.json`), for "move AI Chatrooms to the Applications folder".

import type { UpdateOffer } from "../../bindings/UpdateOffer";
import type { UpdatePhase } from "../../bindings/UpdatePhase";
import type { UpdateStatus } from "../../bindings/UpdateStatus";

/** Stand-in of `UpdateSystem` of U5. Replaced when #579 merges. */
export type UpdateSystem = "macos" | "windows" | "linux" | "other";

/** Stand-in of the fields of U5. Replaced when #579 merges. */
type StatusOfU5 = UpdateStatus & { system?: UpdateSystem };
type OfferOfU5 = UpdateOffer & { path?: string | null };
type BrokenOfU5 = Extract<UpdatePhase, { kind: "broken" }> & { previousApp?: string | null };

export type UpdateFacts = {
  system: UpdateSystem;
  appName: string;
  /** Remote access is `on` or `starting` (section 7.6). */
  remoteOn: boolean;
  /** The macOS app has the ad-hoc signature (a value that the release build sets). */
  adHocSignature: boolean;
};

/**
 * The system from the user agent of the webview: WebKit on macOS says
 * "Macintosh", WebView2 says "Windows", WebKitGTK says "Linux".
 * TODO(U5): delete this guess when #579 merges; read `UpdateStatus.system`.
 */
export function guessSystem(userAgent: string): UpdateSystem {
  if (/Macintosh|Mac OS X/i.test(userAgent)) return "macos";
  if (/Windows/i.test(userAgent)) return "windows";
  if (/Linux|X11/i.test(userAgent)) return "linux";
  return "other";
}

/** The system of this computer: the field of the core, else the guess. */
export function systemOf(status: UpdateStatus | null): UpdateSystem {
  // TODO(U5): `return status.system;` when #579 merges.
  const field = (status as StatusOfU5 | null)?.system;
  if (field !== undefined) return field;
  return guessSystem(typeof navigator === "undefined" ? "" : navigator.userAgent);
}

/**
 * The path of the app for the rows `NoWriteAccess`, `SharedPlace` and
 * `AppImageMissing`, or `null`.
 * TODO(U5): `return offer.path;` when #579 merges.
 */
export function offerPath(offer: UpdateOffer): string | null {
  return (offer as OfferOfU5).path ?? null;
}

/**
 * The path of the earlier app in `Broken`, or `null`. The UI reads no path
 * from `text`: the text is for the log.
 * TODO(U5): `return phase.previousApp;` when #579 merges.
 */
export function previousAppOf(phase: Extract<UpdatePhase, { kind: "broken" }>): string | null {
  return (phase as BrokenOfU5).previousApp ?? null;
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
