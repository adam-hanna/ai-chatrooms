// Typed wrappers for the Tauri commands in src-tauri/src/commands.rs. The UI
// calls the core only through these functions.

import { type InvokeArgs, invoke } from "@tauri-apps/api/core";
import type { AppInfo } from "../bindings/AppInfo";
import { toCoreError } from "./errors";

/** Calls a Tauri command. Rejects with a `CoreError`. */
async function call<T>(command: string, args?: InvokeArgs): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (reason: unknown) {
    throw toCoreError(reason);
  }
}

/** Returns the facts about the app. Waits until the core has started. */
export function appInfo(): Promise<AppInfo> {
  return call<AppInfo>("app_info");
}
