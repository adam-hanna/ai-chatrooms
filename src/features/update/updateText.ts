// The texts and the buttons of the updater UI (docs/design-updater.md,
// section 9). This file has no React: it decides which text and which
// buttons each state shows, so that each row of the table of section 9.2 has
// a test of its own (`updateText.test.ts`). The core keeps the state
// (`UpdateStatus`); the UI only shows it and sends the actions of the user.
//
// Where the design gives a text, the text here is the same, word for word.

import type { OpenPageReason } from "../../bindings/OpenPageReason";
import type { UpdateOffer } from "../../bindings/UpdateOffer";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import type { WorkingMember } from "../../bindings/WorkingMember";
import { offerPath, previousAppOf, type UpdateFacts } from "./facts";

/** An action of a button of the dialog. */
export type UpdateButtonAction =
  | "update"
  | "release_page"
  | "skip"
  | "cancel"
  | "restart_now"
  | "restart_when_idle"
  | "later"
  | "try_again"
  | "dismiss"
  | "close";

export type UpdateButton = {
  action: UpdateButtonAction;
  label: string;
  /** The first button of the row, in bold in the table of section 9.2. */
  primary: boolean;
};

/** One paragraph of the dialog. `path` shows in a monospace box. */
export type UpdateLine = { kind: "text"; text: string } | { kind: "path"; path: string };

/** One row of the list of agents that work now. */
export type WorkingRow = { key: string; member: string; room: string; waitsForApproval: boolean };

/** The content of the dialog "Update" for one state (the rows of section 9.2). */
export type DialogView = {
  /** The row of the table of section 9.2. The tests use it; the UI does not show it. */
  row: DialogRow;
  title: string;
  /** The lines before the list of agents. */
  lines: UpdateLine[];
  /** The plain text notes of the offer, or `null`. */
  notes: string | null;
  /** The date of the offer as the user reads it, or `null`. */
  date: string | null;
  /** The agents that work now, or `null` for no list. */
  working: WorkingRow[] | null;
  /** The lines after the list of agents. */
  after: UpdateLine[];
  buttons: UpdateButton[];
};

export type DialogRow =
  | "offer_install"
  | `offer_${OpenPageReason}`
  | "downloading"
  | "confirm_idle"
  | "confirm_working"
  | "confirm_remote"
  | "waiting"
  | "error"
  | "nothing";

// The texts of section 9.2.

export const MAC_FOLDERS_TEXT = "After the update, macOS can ask again for access to your folders.";
export const PHONE_TOO_TEXT = "Update the phone app too.";
export const DEB_TEXT = "Download the new package and install it with apt.";
export function readOnlyText(appName: string): string {
  return `The app runs from a place that it cannot change. Quit it, move ${appName} to the Applications folder, and start it there.`;
}
export const NO_WRITE_TEXT = "The app cannot change its own files in this place.";
export const NO_WRITE_MAC_TEXT = "macOS does not let the app update itself here.";
export const SHARED_PLACE_TEXT =
  "Other accounts on this computer can change the app in this place, so it does not update itself here. Move it to a folder that only you can change, or download the new version.";
export const APP_IMAGE_MISSING_TEXT = "Download the new version and replace this file.";
export const UNKNOWN_PACKAGE_TEXT =
  "The app does not know how it was installed, so it does not update itself. Download the new version from the release page.";
export const READY_TEXT = "The update is ready. The app restarts to install it.";
export const READY_WORKING_TEXT = "The update is ready. These agents work now:";
export const LOST_WORK_TEXT =
  "If you restart now, their replies in progress are lost. The agents start this work again after the restart, and can do a part of it two times.";
export const REMOTE_TEXT =
  "Remote access is on. After the restart, this computer can show a question, and the phone waits until someone answers it.";
export const REMOTE_AD_HOC_TEXT =
  "Remote access is on. After the restart, the phone cannot connect until somebody types the password at this computer.";
// Issue #604: the state of remote access is not known (before the first
// answer, or after a failed first read). Section 9.2, the bullet "Remote
// access not known": the row stays on the safe side of section 7.6, with no
// "Restart when they finish".
export const REMOTE_UNKNOWN_TEXT =
  "The app cannot tell if remote access is on. If it is on, after the restart this computer can show a question, and the phone waits until someone answers it.";
export const REMOTE_UNKNOWN_AD_HOC_TEXT =
  "The app cannot tell if remote access is on. If it is on, after the restart the phone cannot connect until somebody types the password at this computer.";
export const WAITING_TEXT = "New turns wait. The app restarts when these agents finish:";
export const WAITING_GATE_TEXT =
  "Messages between agents wait for the moderator until the restart.";
export const WAITS_FOR_APPROVAL = "waits for your approval";
export const INSTALLING_TEXT = "Installing. The app restarts by itself.";
export const BROKEN_TEXT =
  "The update failed, and the app could not be put back. Your data is safe.";
/** How to leave the page of `Broken`: the core stopped, so only a quit of the app helps. */
export const BROKEN_QUIT_TEXT = "Quit the app. Then install the new version from the release page.";
/**
 * The offer and the error rows when the switch "Check for updates" is off:
 * the core refuses `start_update` (section 5.2), so the row has no button
 * that downloads.
 */
export const SWITCH_OFF_TEXT =
  "Updates are off. Turn on “Check for updates” in the settings to update the app here.";
export const NOT_SET_UP_TEXT = "Updates are not set up in this build";
/**
 * What a check sends (decision D7: the settings say it; section 5.3).
 */
export const CHECK_SENDS_TEXT =
  "A check asks GitHub for one public file. It sends the name and version of the update component, and no identifier, no app version and no room data. GitHub sees the IP address of this computer.";

export function versionTitle(version: string): string {
  return `Version ${version}`;
}

/** "Version 0.3.0 is available" (section 9.1). */
export function availableText(version: string): string {
  return `Version ${version} is available`;
}

/** "The update failed: <text>. The app did not change." (section 9.2, Error). */
export function failedText(error: string): string {
  return `The update failed: ${withoutEndStop(error)}. The app did not change.`;
}

/** "The earlier app is at <path>." (section 9.2, Broken). */
export function earlierAppText(path: string): string {
  return `The earlier app is at ${path}.`;
}

/** "Updated to 0.3.0" (section 9.1, after a restart). */
export function updatedText(version: string): string {
  return `Updated to ${version}`;
}

/** "The update to 0.3.0 failed" (section 9.1, after a restart). */
export function installFailedText(version: string): string {
  return `The update to ${version} failed`;
}

function withoutEndStop(text: string): string {
  return text.trim().replace(/\.+$/, "");
}

/** One megabyte for the progress text: 1 000 000 bytes, as the size limit of section 4. */
const MB = 1_000_000;

/**
 * "Downloading 12 of 90 MB". With no total: the count only (section 9.2).
 */
export function progressText(done: number, total: number | null): string {
  const doneMb = Math.floor(Math.max(0, done) / MB);
  if (total === null || !Number.isFinite(total) || total <= 0) {
    return `Downloading ${doneMb} MB`;
  }
  const totalMb = Math.max(1, Math.ceil(total / MB));
  return `Downloading ${Math.min(doneMb, totalMb)} of ${totalMb} MB`;
}

/** The major and minor parts of a version, with no pre-release part. */
function majorMinor(version: string): string | null {
  const match = /^v?(\d+)\.(\d+)/.exec(version.trim());
  return match === null ? null : `${Number(match[1])}.${Number(match[2])}`;
}

/**
 * True when the minor version changes (for example 0.2.4 to 0.3.0): the
 * phone must have the same major and minor version (phone design 7.5).
 */
export function minorChanges(from: string, to: string): boolean {
  const a = majorMinor(from);
  const b = majorMinor(to);
  return a !== null && b !== null && a !== b;
}

/** The date of an offer (RFC 3339) as a local date, or the text itself when it does not parse. */
export function offerDate(date: string | null): string | null {
  if (date === null || date.trim() === "") return null;
  const time = Date.parse(date);
  if (Number.isNaN(time)) return date;
  return new Date(time).toLocaleDateString(undefined, {
    year: "numeric",
    month: "long",
    day: "numeric",
  });
}

function workingRows(working: WorkingMember[], approvals: boolean): WorkingRow[] {
  return working.map((item, index) => ({
    key: `${index}-${item.room}-${item.member}`,
    member: item.member,
    room: item.room,
    waitsForApproval: approvals && item.state === "needs_approval",
  }));
}

const button = (action: UpdateButtonAction, label: string, primary = false): UpdateButton => ({
  action,
  label,
  primary,
});

const CLOSE = button("close", "Close");
const RELEASE_PAGE = button("release_page", "Release page");
const OPEN_RELEASE_PAGE = button("release_page", "Open release page", true);
const SKIP = button("skip", "Skip this version");

function empty(row: DialogRow, title: string): DialogView {
  return { row, title, lines: [], notes: null, date: null, working: null, after: [], buttons: [] };
}

/** The line of the path of the app, when the core gives it. */
function pathLines(offer: UpdateOffer): UpdateLine[] {
  const path = offerPath(offer);
  return path === null ? [] : [{ kind: "path", path }];
}

const text = (value: string): UpdateLine => ({ kind: "text", text: value });

/** The rows "Offer, ..." of section 9.2. */
function offerView(status: UpdateStatus, offer: UpdateOffer, facts: UpdateFacts): DialogView {
  const title = versionTitle(offer.version);
  // "Skip this version" hides the notice; a skipped offer has no such button.
  const skip = offer.skipped ? [] : [SKIP];
  const action = offer.action;
  if (action.kind === "install") {
    const view = empty("offer_install", title);
    view.notes = offer.notes !== null && offer.notes.trim() !== "" ? offer.notes : null;
    view.date = offerDate(offer.date);
    if (facts.system === "macos") view.after.push(text(MAC_FOLDERS_TEXT));
    if (minorChanges(status.currentVersion, offer.version)) view.after.push(text(PHONE_TOO_TEXT));
    if (!status.autoCheck) {
      view.after.push(text(SWITCH_OFF_TEXT));
      view.buttons = [RELEASE_PAGE, ...skip, CLOSE];
      return view;
    }
    view.buttons = [button("update", "Update and restart", true), RELEASE_PAGE, ...skip, CLOSE];
    return view;
  }
  const view = empty(`offer_${action.reason}`, title);
  view.date = offerDate(offer.date);
  switch (action.reason) {
    case "deb_package":
      view.lines = [text(DEB_TEXT)];
      view.buttons = [OPEN_RELEASE_PAGE, ...skip, CLOSE];
      break;
    case "read_only_place":
      view.lines = [text(readOnlyText(facts.appName))];
      view.buttons = [OPEN_RELEASE_PAGE, CLOSE];
      break;
    case "no_write_access":
      view.lines = [text(NO_WRITE_TEXT), ...pathLines(offer)];
      if (facts.system === "macos") view.lines.push(text(NO_WRITE_MAC_TEXT));
      view.buttons = [OPEN_RELEASE_PAGE, CLOSE];
      break;
    case "shared_place":
      view.lines = [text(SHARED_PLACE_TEXT), ...pathLines(offer)];
      view.buttons = [OPEN_RELEASE_PAGE, CLOSE];
      break;
    case "app_image_missing":
      view.lines = [...pathLines(offer), text(APP_IMAGE_MISSING_TEXT)];
      view.buttons = [OPEN_RELEASE_PAGE, CLOSE];
      break;
    case "unknown_package":
      view.lines = [text(UNKNOWN_PACKAGE_TEXT)];
      view.buttons = [OPEN_RELEASE_PAGE, CLOSE];
      break;
  }
  return view;
}

/**
 * The text of the row "Confirm, remote access on" (section 9.2; phone design
 * 22.1), and of the same row when the state of remote access is not known.
 */
function remoteText(facts: UpdateFacts): string {
  const adHoc = facts.system === "macos" && facts.adHocSignature;
  if (facts.remote === "unknown") return adHoc ? REMOTE_UNKNOWN_AD_HOC_TEXT : REMOTE_UNKNOWN_TEXT;
  return adHoc ? REMOTE_AD_HOC_TEXT : REMOTE_TEXT;
}

/**
 * The dialog of a state, or `null` when the state shows the page of
 * `Installing` or `Broken` in place of a dialog.
 */
/**
 * The actions that change something in the core: a download, an install, a
 * restart, a skip, a cancel, or the removal of an error. A button with such
 * an action never takes the first focus (section 9.2): the dialog can open
 * by itself while the user types, and a key press that was meant for the
 * composer must not change the core. Later and Close only close the dialog,
 * and Open release page only opens the browser.
 */
export const UNSAFE_ACTIONS: ReadonlySet<UpdateButtonAction> = new Set([
  "update",
  "try_again",
  "restart_now",
  "restart_when_idle",
  "skip",
  "cancel",
  "dismiss",
]);

/**
 * The button that takes the first focus, or `null` for the title of the
 * dialog: the first button of the row when it is safe, else Later, else a
 * Close that only closes the dialog, else the title.
 */
export function firstFocus(view: DialogView): UpdateButton | null {
  const primary = view.buttons.find((item) => item.primary);
  if (primary !== undefined && !UNSAFE_ACTIONS.has(primary.action)) return primary;
  return (
    view.buttons.find((item) => item.action === "later") ??
    view.buttons.find((item) => item.action === "close") ??
    null
  );
}

export function dialogView(status: UpdateStatus, facts: UpdateFacts): DialogView | null {
  const phase = status.phase;
  switch (phase.kind) {
    case "installing":
    case "broken":
      return null;
    case "downloading": {
      const view = empty("downloading", updateTitle(status));
      view.lines = [text(progressText(phase.done, phase.total))];
      view.buttons = [button("cancel", "Cancel"), CLOSE];
      return view;
    }
    case "confirm": {
      const working = phase.working.length > 0;
      if (facts.remote !== "off") {
        // Section 7.6: no "Restart when they finish" unless remote access is
        // known to be off. The core refuses it while remote access is on.
        const view = empty("confirm_remote", updateTitle(status));
        if (working) {
          view.lines = [text(READY_WORKING_TEXT)];
          view.working = workingRows(phase.working, false);
          view.after = [text(LOST_WORK_TEXT)];
        } else {
          view.lines = [text(READY_TEXT)];
        }
        view.after.push(text(remoteText(facts)));
        view.buttons = [button("restart_now", "Restart now", true), button("later", "Later")];
        return view;
      }
      if (!working) {
        const view = empty("confirm_idle", updateTitle(status));
        view.lines = [text(READY_TEXT)];
        view.buttons = [button("restart_now", "Restart now", true), button("later", "Later")];
        return view;
      }
      const view = empty("confirm_working", updateTitle(status));
      view.lines = [text(READY_WORKING_TEXT)];
      view.working = workingRows(phase.working, false);
      view.after = [text(LOST_WORK_TEXT)];
      view.buttons = [
        button("restart_when_idle", "Restart when they finish", true),
        button("restart_now", "Restart now"),
        button("cancel", "Cancel"),
      ];
      return view;
    }
    case "waiting": {
      const view = empty("waiting", updateTitle(status));
      view.lines = [text(WAITING_TEXT)];
      view.working = workingRows(phase.working, true);
      view.after = [text(WAITING_GATE_TEXT)];
      view.buttons = [button("restart_now", "Restart now"), button("cancel", "Cancel"), CLOSE];
      return view;
    }
    case "idle":
    case "checking": {
      if (status.error !== null) {
        const view = empty("error", updateTitle(status));
        view.lines = [text(failedText(status.error))];
        if (!status.autoCheck) view.lines.push(text(SWITCH_OFF_TEXT));
        const canTry = status.autoCheck && status.offer?.action.kind === "install";
        view.buttons = [
          ...(canTry ? [button("try_again", "Try again", true)] : []),
          RELEASE_PAGE,
          // Close removes the error in the core (`dismiss_update_result`),
          // so that the offer with "Skip this version" comes back.
          button("dismiss", "Close"),
        ];
        return view;
      }
      if (status.offer !== null) {
        return offerView(status, status.offer, facts);
      }
      const view = empty("nothing", "Update");
      view.lines = [text("No update is available now.")];
      view.buttons = [CLOSE];
      return view;
    }
  }
}

function updateTitle(status: UpdateStatus): string {
  return status.offer === null ? "Update" : versionTitle(status.offer.version);
}

/**
 * The text of the line at the bottom of the sidebar (section 9.1), or `null`
 * for no line. An offer that is not skipped shows "Version 0.3.0 is
 * available"; a download shows its progress. After the download the line
 * stays until the user answers, so that "Later" can come back.
 */
export const WAITING_LINE = "The app restarts when the agents finish";

export function sidebarText(status: UpdateStatus | null): string | null {
  if (status === null) return null;
  const phase = status.phase;
  switch (phase.kind) {
    case "downloading":
      return progressText(phase.done, phase.total);
    case "confirm":
      return "The update is ready";
    case "waiting":
      return WAITING_LINE;
    case "installing":
    case "broken":
      return null;
    case "idle":
    case "checking":
      if (status.offer === null || status.offer.skipped) return null;
      return availableText(status.offer.version);
  }
}

/** The page that covers the window (`Installing`, `Broken`), or `null`. */
export type CoverView =
  | { kind: "installing"; text: string }
  | { kind: "broken"; text: string; path: string | null; quit: string };

export function coverView(status: UpdateStatus | null): CoverView | null {
  if (status === null) return null;
  const phase = status.phase;
  if (phase.kind === "installing") return { kind: "installing", text: INSTALLING_TEXT };
  if (phase.kind === "broken") {
    // With no path, the sentence of the path is left out (section 9.2).
    return {
      kind: "broken",
      text: BROKEN_TEXT,
      path: previousAppOf(phase),
      quit: BROKEN_QUIT_TEXT,
    };
  }
  return null;
}

/** The line after a restart (section 9.1), or `null`. */
export type ResultView =
  | { kind: "updated"; text: string }
  | { kind: "failed"; text: string; error: string };

export function resultView(status: UpdateStatus | null): ResultView | null {
  const result = status?.lastInstall ?? null;
  if (result === null) return null;
  if (result.kind === "updated") return { kind: "updated", text: updatedText(result.to) };
  return { kind: "failed", text: installFailedText(result.to), error: result.text };
}

/**
 * The text of the last check in the settings group "Updates" (section 9.1):
 * the time and the result.
 */
export function lastCheckText(status: UpdateStatus, now: (at: number) => string): string {
  if (status.phase.kind === "checking") return "Checking…";
  const check = status.lastCheck;
  if (check === null) return "No check yet in this run of the app.";
  const when = now(check.at);
  if (!check.ok) return `The last check failed (${when}).`;
  // The offer shows on its own line of the group.
  if (status.offer === null) return `Last check: ${when}. This is the newest version.`;
  return `Last check: ${when}.`;
}

/** The time of a check as the user reads it. */
export function checkTime(at: number): string {
  return new Date(at).toLocaleString(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  });
}
