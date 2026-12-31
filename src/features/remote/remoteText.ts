// The texts of the settings group "Remote access" (docs/design-phone.md,
// sections 8, 9, 10, 13, 18 and 19.3). The sentences of sections 19.3 and 18
// are approved by the owner: keep them word for word.

import type { Reason } from "../../bindings/Reason";
import type { RemoteState } from "../../bindings/RemoteState";
import type { StayAwake } from "../../bindings/StayAwake";
import type { UpdateSystem } from "../../bindings/UpdateSystem";

/** Section 19.3: the sentences for each system, next to the switch. */
export const PAIRED_PHONE_TEXT =
  "A paired phone can do almost all that you can do at this computer. Pair only your own phone.";

export const RELAY_TEXT =
  "The company that runs the relay can see your IP address and when you use the app, but not what you write. A relay that does not follow its protocol can also show all the IP addresses of this computer, also those of your local network, to a device of its choice.";

export const ADDRESS_TEXT =
  "While remote access is on, a device that knows the address of this computer in the app can find its IP addresses. A removed phone and a person who saw the QR code know this address.";

export const LOST_PHONE_TEXT =
  "If you lose your phone, remove it at the computer as soon as you can. From the phone app you cannot let a phone in, only remove one.";

/**
 * Section 18: the relays and their terms. With an own relay, the public
 * relays are not used, so their terms do not apply. The page can know an own
 * relay only after the check of the settings file; before it, the first
 * words say when the public relays apply, so the text stays true.
 */
export function previewText(ownRelay: string | null): string {
  const preview = "Remote access is a preview with no promise.";
  const ends =
    "The content of your connections is encrypted from end to end, so the relay cannot read it. But the relay sees the IP addresses, the times and the amounts of data.";
  if (ownRelay !== null) {
    return `${preview} It uses your own relay. ${ends}`;
  }
  return `${preview} With no own relay, it uses the free public relays of the company behind iroh. The company says that they are for “development and hobby use only”, with a speed limit and no promise of service, and: “We recommend against using public relays for sensitive or confidential data.” ${ends}`;
}

/**
 * The texts next to the switch, in their order. `systemWarning` is the
 * warning of section 19.3 for Windows and Linux as the core gives it in the
 * view (`systemWarning`, `null` on macOS). The core builds it from the
 * catalog, so this page has no provider name (`src/core/providerNames.test.ts`),
 * and it is the same text as in the question "Turn on remote access?"
 * (issue #598).
 */
export function switchTexts(systemWarning: string | null): string[] {
  const texts = [PAIRED_PHONE_TEXT, RELAY_TEXT, ADDRESS_TEXT];
  if (systemWarning !== null) {
    texts.push(systemWarning);
  }
  texts.push(LOST_PHONE_TEXT);
  return texts;
}

/** Section 10: the questions of the OS at the first start, before the user turns remote access on. */
export function networkText(system: UpdateSystem | null): string | null {
  switch (system) {
    case "macos":
      return "macOS can ask if the app may find devices on your local network. If you refuse, the relay still works.";
    case "windows":
      return "The Windows firewall can ask at the first start. If you refuse, the relay still works.";
    case "linux":
      return null;
    default:
      return "Your system can ask if the app may use the local network, or its firewall can ask. If you refuse, the relay still works.";
  }
}

/** Section 9.4: the page in the state `starting`. */
export const STARTING_TEXT = "Your computer can ask for your permission to use the key.";

/** Section 8.1, step 2. */
export const PASSWORD_TEXT = "This text is like a password for 5 minutes.";

/** Section 13.3. */
export const STAY_AWAKE_TEXT =
  "It has an effect only while remote access is on. It stops only the sleep of an idle computer, not of the screen. A laptop still sleeps when it is closed, and a computer that sleeps cannot be reached.";

export const STAY_AWAKE_LABELS: Record<StayAwake, string> = {
  while_agents_work: "While agents work",
  while_remote_access_is_on: "While remote access is on",
  never: "Never",
};

/** Section 13.2. */
export const START_AT_LOGIN_TEXT =
  "The app starts with no window when you log in. It turns off when remote access turns off.";

/** Section 13.2, issue #624: the OS did not answer the read of the login item. */
export const LOGIN_UNKNOWN_TEXT =
  "Your computer did not say if the app starts at login. The switch shows the last state that the app knows.";

/**
 * Section 13.2, issue #624: the OS still has the login item while remote
 * access is off (the removal at a "Turn off" or a "Reset" failed or got no
 * answer). On macOS and Linux "has" means that the file of the entry exists
 * (issue #631).
 */
export const LOGIN_WHILE_OFF_TEXT =
  "Remote access is off, but the app still starts at login. Turn the switch off to stop it.";

/** Section 18. */
export const OWN_RELAY_TEXT =
  "One https URL of a relay that you run. Leave it empty to use the public relays. The QR code gives it to the phone, and a paired phone finds a new relay through the lookup.";

/**
 * Section 19.3, owner decision of 30 December 2026 (issue #598): the one
 * sentence next to "Own relay" about the lookup service. With an own relay,
 * the endpoint of the computer keeps the preset of iroh with its lookup
 * service (`src-tauri/src/remote/endpoint.rs`, `NetConfig::public`): the
 * computer publishes the URL of its relay there every 5 minutes while remote
 * access is on, and a phone looks it up when its stored relay does not work.
 */
export const LOOKUP_TEXT =
  "With an own relay, the app still uses the public lookup service of the company behind iroh, so that a phone can find this computer: that service gets the URL of your relay, and it sees the IP address of this computer and when remote access is on.";

/**
 * Next to "Turn off" in the state `failed` and after a failed read (design
 * 9.2): "Turn off" writes the mark "off", which needs no key store, so the
 * next start does not turn remote access on.
 */
export const TURN_OFF_TEXT = "Remote access stays off until you turn it on again.";

/**
 * Where "Keep the computer awake" and "Own relay" are not shown: the view
 * says `checked: false`, so a settings file exists that the core did not
 * check in this run, and the view holds default values and not the stored
 * ones (design 9.1, issue #599). With no file, `checked` is true and both
 * controls show.
 */
export const SETTINGS_LATER_TEXT =
  "“Keep the computer awake” and “Own relay” show when remote access turns on. Only then does the app read their stored values.";

/**
 * A "Turn off" answered while the page's "Turn on" still waits: the question
 * of the OS can still be on the screen.
 */
export const QUESTION_OPEN_TEXT = "The question of your computer can still be open.";

/**
 * The first words of the `io` answer of the core when the key store did not
 * take the counter (`store_behind_error` in `src-tauri/src/remote/mod.rs`,
 * design 9.2): the change is in effect, so the page shows it as a warning
 * and not as an error.
 */
export const IN_EFFECT_START = "The change is in effect";

/** Section 9.2. */
export const RESET_TEXT =
  "Your computer asks first. The app makes a new key and forgets each paired phone. Each phone must pair again.";

/** Section 8.3. */
export const NOT_CONFIRMED_TEXT =
  "Not confirmed: the phone did not connect since it was paired. The entry ends after 10 minutes with no connection.";

/**
 * `stateText` as a sentence: with a period, but not after "…" (issue #598:
 * "Starting…." had two periods).
 */
export function stateSentence(state: RemoteState): string {
  const text = stateText(state);
  return /[.…]$/.test(text) ? text : `${text}.`;
}

/** The state of the switch, in a few words. */
export function stateText(state: RemoteState): string {
  switch (state.kind) {
    case "off":
      return "Off";
    case "starting":
      return "Starting…";
    case "on":
      return "On";
    case "failed":
      return "Not on";
  }
}

/**
 * Why remote access is not on (`RemoteState::Failed`). Each kind of the core
 * has its sentence; a kind that this build does not know (a newer core) gets
 * a general sentence that is true for each one. `endpoint_failed` also covers
 * a mark "off" that the app could not remove and a core that did not start:
 * its sentence never says that the app stops.
 */
export function failedText(reason: Reason | { kind: string }): string {
  switch (reason.kind) {
    case "settings_changed":
      return "The settings of remote access changed outside the app. Reset remote access makes a new file and a new key, and each phone must pair again.";
    case "key_store_refused":
      return "The access to the key store was refused. Choose Try again, then allow the access in the question of your computer.";
    case "key_store_locked":
      return "The key store is locked. Unlock it, then choose Try again.";
    case "key_store_failed":
      return "The key store did not answer. Choose Try again.";
    case "no_key_store":
      return "This system has no key store (on Linux, a Secret Service), and remote access needs one. Install or start one, then choose Try again.";
    case "key_unreadable":
      return "An entry of the key store cannot be read. The app does not replace it: Reset remote access makes new keys, and each phone must pair again.";
    case "no_relay":
      // The core gives it only when the address of the own relay cannot be
      // used (`start_endpoint`), before the endpoint starts.
      return "The address of your own relay cannot be used. Change it under Own relay, then choose Try again.";
    case "endpoint_failed":
      return "Remote access did not start. The log of the app has the cause.";
    default:
      return "Remote access does not work now. The log of the app has the cause.";
  }
}

/** The failed states where "Try again" (a "Turn on") can help. */
export function canTryAgain(reason: Reason | { kind: string }): boolean {
  return reason.kind !== "settings_changed" && reason.kind !== "key_unreadable";
}

/** Why a pairing ended (`PairingStep::Ended`). Unknown kinds get a general sentence. */
export function endedText(reason: Reason | { kind: string; side?: string }): string {
  switch (reason.kind) {
    case "no_code":
      return "The code ended. Pair the phone again.";
    case "wrong_code":
      return "A phone sent a wrong code. The code is ended. Pair the phone again.";
    case "code_used":
      return "Another device used this code. Pair the phone again.";
    case "declined":
      return "You chose Do not allow. The phone was not paired.";
    case "too_many_phones":
      return "This computer has 8 paired phones. Remove a phone, then pair again.";
    case "bad_device_key":
      return "The computer refused the key of the phone. Pair the phone again.";
    case "version":
      return "side" in reason && reason.side === "phone"
        ? "Update the phone app, then pair again."
        : "Update the app on the computer, then pair again.";
    default:
      return "The pairing ended. Pair the phone again.";
  }
}

/** The line under the QR code (section 8.1, step 3). */
export const SCAN_TEXT = "Scan this code with the phone app, or type the text into it.";

/** The pairing step `asking` (section 8.1, step 5): the question is a panel of the OS, not of this page. */
export const ASKING_TEXT =
  "Answer the question of your computer. Allow only when your phone shows the same number. If your phone shows an error or no number, choose Do not allow.";

/** The time left of a code, as "m:ss". */
export function timeLeft(endsAt: number, now: number): string {
  const seconds = Math.max(0, Math.ceil((endsAt - now) / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}
