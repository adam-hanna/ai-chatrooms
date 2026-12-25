// The calls of the core that the agent window makes in the app (#459). The
// tests give a fake in their place.

import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { CoreResync } from "../../bindings/CoreResync";
import { getAgent, readRoomEvents, readTranscript, readTurn, stopTurn } from "../../core/commands";
import {
  type CoreEvent,
  EVENTS,
  onMemberActivity,
  onMemberChanged,
  onRoomChanged,
  onRoomDeleted,
  onRoomEvent,
} from "../../core/events";
import type { AgentWindowApi } from "./controller";

/**
 * The events that the agent window listens to (docs/design-agent-view.md,
 * section 3.3). Tauri runs the script of an event only in a webview that
 * listens to its name, so the window gets no other event of the app.
 */
export const AGENT_WINDOW_EVENTS = [
  EVENTS.coreResync,
  EVENTS.memberActivity,
  EVENTS.memberChanged,
  EVENTS.roomChanged,
  EVENTS.roomDeleted,
  // #459, issue 5 (d): the marks of compaction, restart and moderator control.
  EVENTS.roomEvent,
] as const;

/**
 * Listens to each event of `AGENT_WINDOW_EVENTS`. Resolves when each
 * listener exists. When one listener fails, it removes the others and
 * rejects.
 */
export async function onAgentWindowEvents(
  handler: (event: CoreEvent) => void,
): Promise<UnlistenFn> {
  const results = await Promise.allSettled([
    listen<CoreResync>(EVENTS.coreResync, (event) =>
      handler({ name: EVENTS.coreResync, payload: event.payload }),
    ),
    onMemberActivity((payload) => handler({ name: EVENTS.memberActivity, payload })),
    onMemberChanged((payload) => handler({ name: EVENTS.memberChanged, payload })),
    onRoomChanged((payload) => handler({ name: EVENTS.roomChanged, payload })),
    onRoomDeleted((payload) => handler({ name: EVENTS.roomDeleted, payload })),
    onRoomEvent((payload) => handler({ name: EVENTS.roomEvent, payload })),
  ]);
  const unlisteners = results.flatMap((result) =>
    result.status === "fulfilled" ? [result.value] : [],
  );
  const unlistenAll = () => {
    for (const unlisten of unlisteners) unlisten();
  };
  const failed = results.find((result) => result.status === "rejected");
  if (failed !== undefined) {
    unlistenAll();
    throw failed.reason;
  }
  return unlistenAll;
}

export const agentWindowApi: AgentWindowApi = {
  onCoreEvent: onAgentWindowEvents,
  getAgent,
  readTranscript,
  readTurn,
  stopTurn,
  readRoomEvents,
};
