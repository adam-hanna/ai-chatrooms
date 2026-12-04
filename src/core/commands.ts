// Typed wrappers for the Tauri commands in src-tauri/src/commands.rs. The UI
// calls the core only through these functions.

import { type InvokeArgs, invoke } from "@tauri-apps/api/core";
import type { AppInfo } from "../bindings/AppInfo";
import { toCoreError } from "./errors";

/**
 * The names of the Tauri commands. Keep them equal to src-tauri/src/command_list.rs.
 * A test checks it. Keep one entry on each line, in alphabetical order.
 */
export const COMMANDS = {
  appInfo: "app_info",
} as const;

type CommandName = (typeof COMMANDS)[keyof typeof COMMANDS];

/** Calls a Tauri command. Rejects with a `CoreError`. */
async function call<T>(command: CommandName, args?: InvokeArgs): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (reason: unknown) {
    throw toCoreError(reason);
  }
}

/** Returns the facts about the app. Waits until the core has started. */
export function appInfo(): Promise<AppInfo> {
  return call<AppInfo>(COMMANDS.appInfo);
}
