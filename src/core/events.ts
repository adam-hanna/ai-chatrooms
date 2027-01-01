// Typed wrappers for the Tauri events in src-tauri/src/events.rs. Keep each
// event name here equal to its name there (docs/design.md, section 8.2).
//
// An event that the core sends before the UI listens is lost. Listen first, then
// call the command that returns the same state.

import type { ActivityEvent } from "../bindings/ActivityEvent";
import type { AppInfo } from "../bindings/AppInfo";
import type { ApprovalView } from "../bindings/ApprovalView";
import type { CoreResync } from "../bindings/CoreResync";
import type { DataChanged } from "../bindings/DataChanged";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RemoteAccessView } from "../bindings/RemoteAccessView";
import type { RoomDeleted } from "../bindings/RoomDeleted";
import type { RoomEventView } from "../bindings/RoomEventView";
import type { RoomSummary } from "../bindings/RoomSummary";
import type { UpdateStatus } from "../bindings/UpdateStatus";
import { transport, type UnlistenFn } from "./transport";

/** Keep one entry on each line, in alphabetical order. */
export const EVENTS = {
  approvalChanged: "approval://changed",
  coreReady: "core://ready",
  coreResync: "core://resync",
  dataChanged: "data://changed",
  memberActivity: "member://activity",
  memberChanged: "member://changed",
  messageAppended: "message://appended",
  providersChanged: "providers://changed",
  remoteChanged: "remote://changed",
  roomChanged: "room://changed",
  roomDeleted: "room://deleted",
  roomEvent: "room://event",
  updateChanged: "update://changed",
} as const;

/** The payload of each event, by its name. */
export type EventPayloads = {
  /** A permission request opens, is answered or closes (docs/design-m3.md, section 13.2). */
  [EVENTS.approvalChanged]: ApprovalView;
  [EVENTS.coreReady]: AppInfo;
  /** State events were lost. Read each snapshot again (design 8.2). */
  [EVENTS.coreResync]: CoreResync;
  /** A part of the data changed. Read it again (docs/design-phone.md, section 11.1). */
  [EVENTS.dataChanged]: DataChanged;
  [EVENTS.memberActivity]: ActivityEvent;
  [EVENTS.memberChanged]: MemberView;
  [EVENTS.messageAppended]: MessageView;
  [EVENTS.providersChanged]: ProviderStatus[];
  /** The state of remote access changed (docs/design-phone.md, section 5.3). */
  [EVENTS.remoteChanged]: RemoteAccessView;
  [EVENTS.roomChanged]: RoomSummary;
  /** A closed room and its rows were deleted (docs/design-m4.md, section 8.3). */
  [EVENTS.roomDeleted]: RoomDeleted;
  /** A room event: a join, a pause, a guardrail (docs/design-m2.md, section 3.4). */
  [EVENTS.roomEvent]: RoomEventView;
  /** The state of the updater changed (docs/design-updater.md, section 4.2). */
  [EVENTS.updateChanged]: UpdateStatus;
};

export type EventName = keyof EventPayloads;

/** One event of the core with its payload. The reducer of the UI takes it. */
export type CoreEvent = {
  [Name in EventName]: { name: Name; payload: EventPayloads[Name] };
}[EventName];

function on<Name extends EventName>(
  name: Name,
  handler: (payload: EventPayloads[Name]) => void,
): Promise<UnlistenFn> {
  return transport.listen(name, (payload) => {
    handler(payload as EventPayloads[Name]);
  });
}

/** Calls `handler` when the startup of the core is complete. */
export function onCoreReady(handler: (info: AppInfo) => void): Promise<UnlistenFn> {
  return on(EVENTS.coreReady, handler);
}

/** Calls `handler` when a room is made or its state changes. */
export function onRoomChanged(handler: (room: RoomSummary) => void): Promise<UnlistenFn> {
  return on(EVENTS.roomChanged, handler);
}

/** Calls `handler` when a closed room was deleted. */
export function onRoomDeleted(handler: (deleted: RoomDeleted) => void): Promise<UnlistenFn> {
  return on(EVENTS.roomDeleted, handler);
}

/** Calls `handler` when the status or the pending count of a member changes. */
export function onMemberChanged(handler: (member: MemberView) => void): Promise<UnlistenFn> {
  return on(EVENTS.memberChanged, handler);
}

/** Calls `handler` when a message is committed, and again when one of its deliveries fails. */
export function onMessageAppended(handler: (message: MessageView) => void): Promise<UnlistenFn> {
  return on(EVENTS.messageAppended, handler);
}

/** Calls `handler` when the core writes a room event. */
export function onRoomEvent(handler: (event: RoomEventView) => void): Promise<UnlistenFn> {
  return on(EVENTS.roomEvent, handler);
}

/** Calls `handler` when a permission request opens, is answered or closes. */
export function onApprovalChanged(handler: (approval: ApprovalView) => void): Promise<UnlistenFn> {
  return on(EVENTS.approvalChanged, handler);
}

/** Calls `handler` for each driver event of a turn. */
export function onMemberActivity(handler: (activity: ActivityEvent) => void): Promise<UnlistenFn> {
  return on(EVENTS.memberActivity, handler);
}

/** Calls `handler` when a refresh of the providers ends. */
export function onProvidersChanged(
  handler: (providers: ProviderStatus[]) => void,
): Promise<UnlistenFn> {
  return on(EVENTS.providersChanged, handler);
}

/** Calls `handler` when a command wrote a part of the data (docs/design-phone.md, section 11.1). */
export function onDataChanged(handler: (changed: DataChanged) => void): Promise<UnlistenFn> {
  return on(EVENTS.dataChanged, handler);
}

/** Calls `handler` when the state of remote access changes. */
export function onRemoteChanged(handler: (view: RemoteAccessView) => void): Promise<UnlistenFn> {
  return on(EVENTS.remoteChanged, handler);
}

/** Calls `handler` when the state of the updater changes. */
export function onUpdateChanged(handler: (status: UpdateStatus) => void): Promise<UnlistenFn> {
  return on(EVENTS.updateChanged, handler);
}

/**
 * Listens to each event of the core. Resolves when all listeners exist, so
 * that the caller can then read the state with a command. The returned
 * function removes all listeners.
 */
export async function onCoreEvent(handler: (event: CoreEvent) => void): Promise<UnlistenFn> {
  const names = Object.values(EVENTS) as EventName[];
  const results = await Promise.allSettled(
    names.map((name) =>
      transport.listen(name, (payload) => {
        handler({ name, payload } as CoreEvent);
      }),
    ),
  );
  const unlisteners = results.flatMap((result) =>
    result.status === "fulfilled" ? [result.value] : [],
  );
  const failed = results.find((result) => result.status === "rejected");
  const unlistenAll = () => {
    for (const unlisten of unlisteners) {
      unlisten();
    }
  };
  if (failed !== undefined) {
    unlistenAll();
    throw failed.reason;
  }
  return unlistenAll;
}
