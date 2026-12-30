// The facts that the texts of the dialog need and that `UpdateStatus` does
// not hold (docs/design-updater.md, section 9.2). This file is the one small
// adapter for them, so that a later contract changes only this file:
//
// - `system`: "On macOS also ...". No command gives the system to the UI
//   (#541: the UI does not know the system). Until the core gives it, the
//   adapter reads the user agent of the webview: WebKit on macOS says
//   "Macintosh", WebView2 says "Windows", WebKitGTK says "Linux".
// - `appPath`: the rows `NoWriteAccess`, `SharedPlace` and `AppImageMissing`
//   show the path of the app. `OpenPageReason` has no path yet, so it is
//   `null` and the dialog shows no path line.
// - `remoteOn` and `adHocSignature`: the rows "Confirm, remote access on"
//   (section 7.6; phone design 22.1). Remote access is not built
//   (`get_remote_access` does not exist yet), so remote access is off.
// - `appName`: the product name from `app_info` (`productName` of
//   `tauri.conf.json`), for "move AI Chatrooms to the Applications folder".

export type UpdateSystem = "macos" | "windows" | "linux" | "unknown";

export type UpdateFacts = {
  system: UpdateSystem;
  appName: string;
  /** The path of the app for the rows of section 9.2 that show it, or `null`. */
  appPath: string | null;
  /** Remote access is `on` or `starting` (section 7.6). */
  remoteOn: boolean;
  /** The macOS app has the ad-hoc signature (a value that the release build sets). */
  adHocSignature: boolean;
};

/** The system of a user agent text of a webview. */
export function systemOf(userAgent: string): UpdateSystem {
  if (/Macintosh|Mac OS X/i.test(userAgent)) return "macos";
  if (/Windows/i.test(userAgent)) return "windows";
  if (/Linux|X11/i.test(userAgent)) return "linux";
  return "unknown";
}

/** The facts of this window, until the core gives them. */
export function currentFacts(appName: string): UpdateFacts {
  const userAgent = typeof navigator === "undefined" ? "" : navigator.userAgent;
  return {
    system: systemOf(userAgent),
    appName,
    appPath: null,
    remoteOn: false,
    adHocSignature: false,
  };
}
