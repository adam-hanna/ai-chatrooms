// The calls of the core that the agent view makes in the app. The tests give
// a fake in their place.

import type { CoreResync } from "../../bindings/CoreResync";
import {
  getAgent,
  readRoomEvents,
  readTranscript,
  readTurn,
  readTurnRow,
  sendOpenPart,
} from "../../core/commands";
import {
  type CoreEvent,
  EVENTS,
  onMemberActivity,
  onMemberChanged,
  onRoomDeleted,
  onRoomEvent,
} from "../../core/events";
import { transport, type UnlistenFn } from "../../core/transport";
import type { AgentViewApi } from "./controller";

/**
 * The events that the agent view listens to (docs/design-agent-view.md,
 * section 3.3). The view has its own listeners: it exists only while its room
 * shows, and the store of the app (`src/state/`) keeps no turns.
 */
export const AGENT_VIEW_EVENTS = [
  EVENTS.coreResync,
  EVENTS.memberActivity,
  EVENTS.memberChanged,
  EVENTS.roomDeleted,
  // #459, issue 5 (d): the marks of compaction, restart and moderator control.
  EVENTS.roomEvent,
] as const;

/**
 * Listens to each event of `AGENT_VIEW_EVENTS`. Resolves when each
 * listener exists. When one listener fails, it removes the others and
 * rejects.
 */
export async function onAgentViewEvents(handler: (event: CoreEvent) => void): Promise<UnlistenFn> {
  const results = await Promise.allSettled([
    transport.listen(EVENTS.coreResync, (payload) =>
      handler({ name: EVENTS.coreResync, payload: payload as CoreResync }),
    ),
    onMemberActivity((payload) => handler({ name: EVENTS.memberActivity, payload })),
    onMemberChanged((payload) => handler({ name: EVENTS.memberChanged, payload })),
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

export const agentViewApi: AgentViewApi = {
  onCoreEvent: onAgentViewEvents,
  getAgent,
  readTranscript,
  readTurn,
  readTurnRow,
  readRoomEvents,
  sendOpenPart,
};
