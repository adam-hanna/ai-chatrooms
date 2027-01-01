// The way of the screens of the phone to the phone Rust (phone issue 4.1).
// Each call goes through the transport (`src/core/transport.ts`, which the
// phone build exchanges for `src/phone/core/transport.ts`). The tests give a
// fake `PhoneApi` to the shell.

import type { AppInfo } from "../../bindings/AppInfo";
import { transport, type UnlistenFn } from "../../core/transport";
import { onLockedAnswer } from "../core/lockedAnswer";
import type { PhoneCommand } from "../core/phoneCommands";
import type {
  ComputerView,
  PairingView,
  PhoneSettings,
  PhoneView,
  Removed,
  SettingsPatch,
} from "./types";

export type PhoneApi = {
  state(): Promise<PhoneView>;
  unlock(): Promise<boolean>;
  lock(): Promise<void>;
  setLock(on: boolean): Promise<PhoneSettings>;
  setSettings(patch: SettingsPatch): Promise<PhoneSettings>;
  log(): Promise<string[]>;
  /** The licence notices of third-party code in the phone app (#611). */
  thirdPartyNotices(): Promise<string>;
  open(computer: string): Promise<void>;
  retry(): Promise<void>;
  pairBegin(text: string): Promise<PairingView>;
  pairFinish(): Promise<ComputerView>;
  pairCancel(): Promise<void>;
  scan(): Promise<string>;
  removeComputer(computer: string): Promise<Removed>;
  /** The prompt of the phone names the phone by this key (design 16.1). */
  removePhone(phoneKey: string): Promise<void>;
  /** The room that the app shows, or `null` (phone design 6.3). */
  interest(room: string | null, roomName: string | null): Promise<void>;
  turnOff(): Promise<void>;
  startAgain(): Promise<void>;
  /** `app_info` of the computer, for the line "A newer phone app exists." */
  appInfo(): Promise<AppInfo>;
  /** Listens to an event. Resolves when the listener exists. */
  listen(event: string, handler: (payload: unknown) => void): Promise<UnlistenFn>;
  /** Calls `handler` at each answer "The app is locked". */
  onLockedAnswer(handler: () => void): () => void;
};

function call<T>(command: PhoneCommand, args: Record<string, unknown> = {}): Promise<T> {
  return transport.call<T>(command, args);
}

export const phoneApi: PhoneApi = {
  state: () => call("phone_state"),
  unlock: () => call("phone_unlock"),
  lock: () => call("phone_lock"),
  setLock: (on) => call("phone_set_lock", { on }),
  setSettings: (patch) => call("phone_settings_set", { patch }),
  log: () => call("phone_log"),
  thirdPartyNotices: () => call("phone_third_party_notices"),
  open: (computer) => call("phone_open", { computer }),
  retry: () => call("phone_retry"),
  pairBegin: (text) => call("phone_pair_begin", { text }),
  pairFinish: () => call("phone_pair_finish"),
  pairCancel: () => call("phone_pair_cancel"),
  scan: () => call("phone_scan"),
  removeComputer: (computer) => call("phone_remove_computer", { computer }),
  removePhone: (phoneKey) => call("phone_remove_phone", { phoneKey }),
  interest: (room, roomName) => call("phone_interest", { room, roomName }),
  turnOff: () => call("phone_turn_off"),
  startAgain: () => call("phone_start_again"),
  appInfo: () => transport.call<AppInfo>("app_info", {}),
  listen: (event, handler) => transport.listen(event, handler),
  onLockedAnswer,
};
