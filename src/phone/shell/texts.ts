// The texts of the screens that only the phone has (docs/design-phone.md,
// sections 7.3, 7.5, 8, 9.5, 12, 16 and 17; phone issue 4.1). Where the design
// or the phone Rust has a sentence, it is here word for word, and
// `texts.test.ts` compares it with its source.

import type { Reason } from "../../bindings/Reason";
import type { PhoneNotice } from "./types";

// ---------------------------------------------------------------------------
// The error kinds and sentences of the phone Rust (`mobile/src-tauri/src/`)

/** `phone::SENT_WHILE_LOCKED`: the change was sent; no "try again". */
export const SENT_WHILE_LOCKED = "sent_while_locked";
/** `phone::STARTED_AGAIN`: "Start again" dropped the answer; the change may be done. */
export const STARTED_AGAIN = "started_again";
/** `phone::PAIRING_STOPPED`: "Back" stopped the pairing. */
export const PAIRING_STOPPED = "pairing_stopped";
/** `device::NO_DEVICE_LOCK` (design 16.1). */
export const NO_DEVICE_LOCK_TEXT =
  "This phone has no screen lock, so the app cannot ask for your confirmation. Set a PIN or a screen lock on the phone first.";
/** `client::OUTCOME_UNKNOWN` of the shared crate (design 6.4). */
export const OUTCOME_UNKNOWN_TEXT =
  "It is not known if this action was done. Look before you try again.";

// ---------------------------------------------------------------------------
// The reasons (design 7.3, 8.1, 8.5, 9.5 and 18)

/** Design 9.5: the time with no answer after which the hint about a password shows. */
export const PASSWORD_HINT_AFTER_MS = 2 * 60 * 1000;

/**
 * The hint after 2 minutes with no answer (design 9.5). The phone does not
 * know the system of the computer (the `Welcome` frame does not say it), so
 * the hint does not name macOS (orchestrator decision on issue #530).
 */
export const PASSWORD_HINT =
  "After an update of the app, the computer can wait for a person to type the password at the computer.";

/** The sentence for each reason (`Reason` of the shared crate): one for each kind. */
export function reasonText(reason: Reason): string {
  switch (reason.kind) {
    case "not_paired":
      return "This computer removed this phone. Pair it again.";
    case "version":
      return reason.side === "phone" ? "Update the phone app." : "Update the app on the computer.";
    case "remote_off":
      return "Remote access is off on the computer.";
    case "replaced":
      return "A newer connection of this phone to the computer is open.";
    case "stopping":
      return reason.update
        ? "The app on the computer restarts for an update."
        : "The app on the computer closed.";
    case "bad_frame":
      return "The computer sent data that this phone cannot read. The log of the phone has a line.";
    case "unreachable":
      return "The computer does not answer. If it removed this phone, pair it again.";
    case "waits_for_password":
      return `The computer does not answer. ${PASSWORD_HINT}`;
    case "offline":
      return "The phone has no network.";
    case "code_used":
      return "Another device used this code. Choose 'Do not allow' at the computer.";
    case "wrong_code":
      return "The code was wrong. Make a new code at the computer.";
    case "no_code":
      return "The code ended. Make a new code at the computer.";
    case "declined":
      return "The computer did not allow this phone.";
    case "too_many_phones":
      return "The computer has 8 phones. Remove one at the computer first.";
    case "bad_device_key":
      return "The computer refused the key of this phone. Pair again.";
    case "settings_changed":
      return "The settings of remote access changed outside the app on the computer. Reset remote access at the computer, then pair again.";
    case "key_store_refused":
      return "The computer was refused the access to its key store. Allow the access at the computer.";
    case "key_store_locked":
      return "The key store of the computer is locked. Unlock it at the computer.";
    case "key_store_failed":
      return "The key store of the computer did not answer. Try again at the computer.";
    case "no_key_store":
      return "The computer has no key store, and remote access needs one.";
    case "key_unreadable":
      return "A key of the computer cannot be read. Reset remote access at the computer, then pair again.";
    case "no_relay":
      return "No relay answers. A phone on the same network as the computer can still connect.";
    case "endpoint_failed":
      return "Remote access did not start on the computer.";
    default:
      return unknownReason(reason);
  }
}

/** A kind that this build does not know (a newer computer): a general sentence. */
function unknownReason(_reason: never): string {
  return "The phone cannot reach the computer now.";
}

// ---------------------------------------------------------------------------
// The line with no connection (design 12)

export const NO_CONNECTION_TEXT = "No connection. Trying again…";

// ---------------------------------------------------------------------------
// The notices (design 17, and the notices of a removal of PR #600)

/**
 * The kinds of `phone://notice` that this build knows: the kinds of
 * `NoticeKind` of the desktop and the kinds of `src-tauri/src/remote/phones.rs`.
 * `texts.test.ts` reads both sources.
 */
export const NOTICE_KINDS = [
  "approval",
  "agent_error",
  "guardrail",
  "quiet",
  "api_key_route",
  "new_phone",
  "not_saved",
  "not_removed",
  "removed",
  "removal_pending",
] as const;

export type NoticeKindName = (typeof NOTICE_KINDS)[number];

/**
 * A name of the computer as the phone shows it: no control or format
 * character (Unicode Cc and Cf, also each mark that changes the direction of
 * text), no line or paragraph separator, and no white space at the ends, as
 * `pairing::clean_name` of the shared crate (review of PR #626, P3-6). The
 * name is not cut. `?` when nothing is left.
 */
export function cleanName(raw: string | null): string {
  const kept = (raw ?? "").replace(/[\p{Cc}\p{Cf}\u2028\u2029]/gu, "").trim();
  return kept === "" ? "?" : kept;
}

/** A part of the text of a notice: words, or a name that the screen isolates (`<bdi>`). */
export type NoticePart = string | { name: string };

function nameOf(raw: string | null): NoticePart {
  return { name: cleanName(raw) };
}

const NOTICE_PARTS: Record<NoticeKindName, (notice: PhoneNotice) => NoticePart[]> = {
  approval: (n) =>
    n.count > 1
      ? [nameOf(n.roomName), `: ${n.count} approvals wait.`]
      : n.memberName !== null
        ? [nameOf(n.roomName), ": ", nameOf(n.memberName), " needs approval."]
        : [nameOf(n.roomName), ": an approval waits."],
  agent_error: (n) =>
    n.count > 1
      ? [nameOf(n.roomName), `: ${n.count} agents stopped with an error.`]
      : n.memberName !== null
        ? [nameOf(n.roomName), ": ", nameOf(n.memberName), " stopped with an error."]
        : [nameOf(n.roomName), ": an agent stopped with an error."],
  guardrail: (n) =>
    n.count > 1
      ? [nameOf(n.roomName), `: ${n.count} messages wait for your decision.`]
      : [nameOf(n.roomName), ": a message waits for your decision."],
  quiet: (n) => [nameOf(n.roomName), " is quiet."],
  api_key_route: (n) =>
    n.count > 1
      ? [nameOf(n.roomName), `: ${n.count} agents now use your API key.`]
      : n.memberName !== null
        ? [nameOf(n.roomName), ": ", nameOf(n.memberName), " now uses your API key."]
        : [nameOf(n.roomName), ": an agent now uses your API key."],
  new_phone: (n) => [
    "A new phone ",
    nameOf(n.memberName),
    " connected to ",
    nameOf(n.roomName),
    ". If it is not yours, remove it at the computer.",
  ],
  not_saved: (n) => [
    "The removal is in effect, but ",
    nameOf(n.roomName),
    " did not save it. After a restart of the app on the computer, the phone can be in the list again. Check the list of phones at the computer.",
  ],
  not_removed: (n) => [
    nameOf(n.roomName),
    " did not remove the phone. The list of phones is as before.",
  ],
  removed: (n) => ["The phone ", nameOf(n.memberName), " was removed."],
  removal_pending: () => [
    "The removal did not end yet. The computer can show a question first. Check the list of phones at the computer later.",
  ],
};

function isKnownKind(kind: string): kind is NoticeKindName {
  return (NOTICE_KINDS as readonly string[]).includes(kind);
}

/** The parts of the text of a notice. A kind that this build does not know gets a general text. */
export function noticeParts(notice: PhoneNotice): NoticePart[] {
  return isKnownKind(notice.kind)
    ? NOTICE_PARTS[notice.kind](notice)
    : ["Something on your computer needs your attention."];
}

/** The text of a notice, with each name in quotes (for a test and a screen reader). */
export function noticeText(notice: PhoneNotice): string {
  return noticeParts(notice)
    .map((part) => (typeof part === "string" ? part : `"${part.name}"`))
    .join("");
}

/**
 * The kinds that the app itself already shows (the approvals, the errors of
 * the agents, the gate, the quiet rooms and the API key: `NoticeKind` of the
 * desktop). The phone shows them as a notification of the system only; the
 * box of the app holds the notices that only the phone has.
 */
const APP_SHOWS: readonly string[] = [
  "approval",
  "agent_error",
  "guardrail",
  "quiet",
  "api_key_route",
];

/** True when the notice goes into the box of the app (each kind that the app does not show itself). */
export function shownInApp(kind: string): boolean {
  return !APP_SHOWS.includes(kind);
}

/** The notices of a removal that a phone asked for: a fault the user must check. */
export function isRemovalProblem(kind: string): boolean {
  return kind === "not_saved" || kind === "not_removed" || kind === "removal_pending";
}

/** Design 6.4: `phone://restarted`. */
export const RESTARTED_TEXT = `The app on the computer restarted. If an action was on the way, it is not known if this action was done. Look before you try again.`;

// ---------------------------------------------------------------------------
// The screens

export const STARTING_TEXT = "The phone app starts…";
export const READ_FAILED_START = "The phone app could not read its state:";

export const LOCKED_TITLE = "The app is locked";
export const LOCKED_HINT =
  "Unlock it with the screen lock of the phone: your face, your fingerprint or the code. The app shows nothing of your computer while it is locked.";
/**
 * The hint of the switch of the lock. Words that are true on iOS and on
 * Android: the design gives no exact text (review of PR #626, round 2).
 */
export const LOCK_OFF_HINT =
  "To turn the lock off, the phone asks for its screen lock: your face, your fingerprint or the code.";
export const UNLOCK_WAITING = "Waiting for your confirmation…";
export const NOT_UNLOCKED = "The app is still locked. Try again.";

export const START_AGAIN_LABEL = "Start again on this phone";
export const START_AGAIN_QUESTION =
  "Start again on this phone? This removes the key of this phone, its list of computers and its settings. Then pair each computer again. The computers still list this phone: remove it there.";
export const START_AGAIN_BUSY = "Starting again on this phone… This can take a few seconds.";

export const COMPUTERS_TITLE = "Computers";
export const NO_COMPUTER_TEXT =
  "No computer is paired with this phone. At the computer, open Settings, then Remote access, turn it on and select Pair a phone.";
export const REMOVE_COMPUTER_QUESTION =
  "Remove this computer from this phone? To connect again, pair it again.";
export const NOT_TOLD_TEXT =
  "The computer was removed from this phone, but the computer did not confirm that it removed this phone. Check the list of phones at the computer, and remove this phone there.";

export const PAIR_TITLE = "Pair a computer";
export const PAIR_TEXT_LABEL = "The text that the computer shows";
export const PAIR_TEXT_HINT =
  "At the computer, select Pair a phone, then Show as text. Type or paste the text here. The text is like a password for 5 minutes.";
export const PAIR_BEGIN_BUSY = "Connecting to the computer…";
export const PAIR_DIGITS_TEXT =
  "The computer asks if it can allow this phone. Choose Allow at the computer only when it shows the same number.";
export const PAIR_STOPPING = "Stopping the pairing… This can take up to 2 seconds.";
export const PAIR_SCAN_BUSY = "Waiting for the camera…";

export const CONNECTING_TITLE = "Connecting";
/** The heading of a link that stopped: the phone does not try by itself. */
export const NO_CONNECTION_TITLE = "No connection";
export const CHOOSE_ANOTHER = "Choose another computer";

export const OTHER_PHONE_HINT =
  "Type the short key of the other phone, as the list of phones at the computer shows it, or as 'Remove another phone' on the other phone shows it. The phone app cannot read the list of the computer.";
/** P2-B of the review of PR #626: the key of this phone is not the way to remove it. */
export const OWN_KEY_TEXT =
  "This is the short key of this phone. To remove this phone, use Remove this computer.";
export const SHORT_KEY_FORM =
  "A short key has 8 characters: the digits 0 to 9 and the letters a to f.";
/** The answer of the phone Rust says only that the request went (P3-4 of the review of PR #626). */
export const REQUEST_SENT_TEXT =
  "The request went to the computer. While the phone is connected, a notice shows the result.";
export const TURN_OFF_SENT_TEXT =
  "The request went to the computer. When the computer turns remote access off, the line at the top says so.";
export const TURN_OFF_QUESTION =
  "Turn off remote access on the computer? Each phone loses its connection. Only a person at the computer can turn it on again.";
export const NEWER_PHONE_APP = "A newer phone app exists.";
export const NAMES_HINT =
  "The switches of the computer also apply: the phone can only turn off a notice that the computer sends, never turn on one that the computer turned off.";

/**
 * Design 7.5: the computer has a newer patch version of the same major and
 * minor version. A pre-release part does not count.
 */
export function newerPhoneAppExists(phone: string, computer: string): boolean {
  const read = (version: string): number[] | null => {
    const match = /^(\d+)\.(\d+)\.(\d+)/.exec(version.trim());
    return match === null ? null : [Number(match[1]), Number(match[2]), Number(match[3])];
  };
  const a = read(phone);
  const b = read(computer);
  if (a === null || b === null) return false;
  return a[0] === b[0] && a[1] === b[1] && (b[2] ?? 0) > (a[2] ?? 0);
}
