// Typed wrappers for the Tauri events in src-tauri/src/events.rs. Keep each
// event name here equal to its name there.
//
// An event that the core sends before the UI listens is lost. Listen first, then
// call the command that returns the same state.

import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { AppInfo } from "../bindings/AppInfo";

export const EVENTS = {
  coreReady: "core://ready",
} as const;

/** Calls `handler` when the startup of the core is complete. */
export function onCoreReady(handler: (info: AppInfo) => void): Promise<UnlistenFn> {
  return listen<AppInfo>(EVENTS.coreReady, (event) => {
    handler(event.payload);
  });
}
