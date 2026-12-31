// The types of the commands and events of the phone Rust
// (`mobile/src-tauri/src/phone.rs`, `settings.rs` and `notices.rs`). The
// phone crate has no ts-rs, so these are written by hand; `types.test.ts`
// compares the field names with the Rust structs.

import type { LinkState } from "../../bindings/LinkState";

/** `device::DeviceLock`: only a hint for the text of the UI (point 6 of PR #609). */
export type DeviceLock = "set" | "none" | "unknown";

/** `phone::ComputerView`: one computer of the list. */
export type ComputerView = {
  key: string;
  called: string;
  computerName: string | null;
  name: string | null;
  shortKey: string;
  pairedAt: number;
  lastSeen: number | null;
  open: boolean;
};

/** `phone::PairingView`: the six digits of a pairing. */
export type PairingView = { digits: string; computerName: string | null };

/** `settings::NoticeSwitches`. */
export type NoticeSwitches = {
  approval: boolean;
  agentError: boolean;
  guardrail: boolean;
  quiet: boolean;
  apiKeyRoute: boolean;
};

/** `settings::PhoneSettings`. */
export type PhoneSettings = {
  lock: boolean;
  showNames: boolean;
  notices: NoticeSwitches;
  name: string;
};

/** `settings::Patch`: each field is optional. */
export type SettingsPatch = {
  showNames?: boolean;
  notices?: NoticeSwitches;
  name?: string;
};

/** `phone::PhoneView`. While the app is locked, it holds only the lock. */
export type PhoneView = {
  locked: boolean;
  deviceLock: DeviceLock;
  mockComputer: boolean;
  canScan: boolean;
  /** The short key of this phone (8 hex characters), `null` while locked or with no key. */
  shortKey: string | null;
  version: string;
  keyProblem: string | null;
  listProblem: string | null;
  settingsProblem: string | null;
  computers: ComputerView[];
  open: string | null;
  link: LinkState | null;
  pairing: PairingView | null;
  settings: PhoneSettings | null;
  noticeLimit: string;
};

/** `phone::Removed`. */
export type Removed = { toldTheComputer: boolean };

/**
 * `notices::Notice`, the payload of `phone://notice`. The UI reads only these
 * fields: a field that a newer computer adds changes nothing.
 */
export type PhoneNotice = {
  kind: string;
  /** The ID of the room, or `null` for a notice of the computer or of an earlier computer (#599). */
  roomId: string | null;
  roomName: string;
  memberName: string | null;
  count: number;
};

/** `phone::PhoneError`: the error of each command, in the form of `CommandError`. */
export type PhoneError = { kind: string; message: string };

/** The events of the phone Rust (`mobile/src-tauri/src/ui.rs`). */
export const PHONE_EVENTS = {
  cover: "phone://cover",
  locked: "phone://locked",
  unlocked: "phone://unlocked",
  link: "phone://link",
  computers: "phone://computers",
  notice: "phone://notice",
  restarted: "phone://restarted",
} as const;
