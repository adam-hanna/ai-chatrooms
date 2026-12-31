// The commands of the phone app itself (docs/design-phone.md, sections 8, 12,
// 16 and 17; phone issue 4.1). The phone Rust answers them; each other
// command goes to the computer through `remote_call`
// (`src/phone/core/transport.ts`).
//
// The one source is `mobile/src-tauri/src/command_list.rs`.
// `phoneCommands.test.ts` compares this list with that file. This file
// imports nothing, so that the transport and the tests can read it.

/** Each command of `mobile/src-tauri/src/command_list.rs` but `remote_call`. */
export const PHONE_COMMANDS = [
  "phone_interest",
  "phone_lock",
  "phone_log",
  "phone_network_changed",
  "phone_open",
  "phone_pair_begin",
  "phone_pair_cancel",
  "phone_pair_finish",
  "phone_remove_computer",
  "phone_remove_phone",
  "phone_rename_computer",
  "phone_retry",
  "phone_scan",
  "phone_set_lock",
  "phone_settings_set",
  "phone_start_again",
  "phone_state",
  "phone_third_party_notices",
  "phone_turn_off",
  "phone_unlock",
] as const;

export type PhoneCommand = (typeof PHONE_COMMANDS)[number];

const NAMES = new Set<string>(PHONE_COMMANDS);

/** True for a command that the phone Rust answers itself. */
export function isPhoneCommand(command: string): command is PhoneCommand {
  return NAMES.has(command);
}
