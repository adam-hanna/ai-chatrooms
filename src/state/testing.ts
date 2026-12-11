// Values for the tests of the UI. The app does not import this file.

import type { ActivityEvent } from "../bindings/ActivityEvent";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RoomSnapshot } from "../bindings/RoomSnapshot";
import type { RoomSummary } from "../bindings/RoomSummary";
import type { CoreEvent } from "../core/events";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";

export const ROOM_ID = "room-1";

export function summary(change: Partial<RoomSummary> = {}): RoomSummary {
  return {
    id: ROOM_ID,
    name: "Review loop",
    brief: "Fix the parser.",
    repoPath: "/work/repo",
    state: "running",
    lastSeq: 0,
    createdAt: 1,
    baseBranch: null,
    settings: DEFAULT_ROOM_SETTINGS,
    pauseReason: null,
    quiet: false,
    needsRouting: 0,
    readSeq: 0,
    closeProposal: null,
    hasModerator: false,
    needsApproval: 0,
    ...change,
  };
}

/** The one factory of each `MemberView` in the tests. */
export function member(id: string, change: Partial<MemberView> = {}): MemberView {
  return {
    id,
    roomId: ROOM_ID,
    name: id,
    kind: "agent",
    role: "implementer",
    provider: "provider-a",
    model: null,
    effort: null,
    permissionPreset: "full_auto",
    state: "idle",
    error: null,
    route: "subscription",
    pendingDeliveries: 0,
    removed: false,
    isModerator: false,
    hold: null,
    cwd: null,
    worktreePath: null,
    branch: null,
    joinedSeq: 0,
    contextPolicy: "compact",
    compactThreshold: 75,
    context: null,
    queued: null,
    adopted: false,
    ...change,
  };
}

export const HUMAN = member("human", {
  kind: "human",
  role: "",
  provider: null,
  permissionPreset: null,
  route: null,
});

export function snapshot(members: MemberView[] = [HUMAN, member("impl")]): RoomSnapshot {
  return { room: summary(), members };
}

export function message(seq: number, change: Partial<MessageView> = {}): MessageView {
  return {
    roomId: ROOM_ID,
    seq,
    from: "human",
    to: ["impl"],
    kind: "message",
    body: `message ${seq}`,
    replyTo: null,
    depth: 0,
    urgent: false,
    routingState: "addressed",
    failedFor: [],
    createdAt: seq,
    decision: null,
    ...change,
  };
}

export function messages(first: number, last: number): MessageView[] {
  const list: MessageView[] = [];
  for (let seq = first; seq <= last; seq += 1) {
    list.push(message(seq));
  }
  return list;
}

export function activity(
  memberId: string,
  kind: ActivityEvent["kind"],
  change: Partial<ActivityEvent> = {},
): ActivityEvent {
  return {
    roomId: ROOM_ID,
    memberId,
    turnId: "turn-1",
    kind,
    text: null,
    tool: null,
    ok: null,
    stop: null,
    ...change,
  };
}

export function provider(id: string, change: Partial<ProviderStatus> = {}): ProviderStatus {
  return {
    id,
    displayName: `Provider ${id}`,
    install: { state: "installed", path: "/usr/local/bin/cli", version: "1.0.0" },
    missingFlags: [],
    credential: "subscription",
    loginCommand: `${id} login`,
    probeFailed: false,
    usable: true,
    capabilities: {
      compact: false,
      compactKeep: false,
      setModelLive: false,
      contextUsage: false,
      permissionRequests: false,
      listSessions: false,
      interrupt: false,
    },
    ...change,
  };
}

export const appended = (payload: MessageView): CoreEvent => ({
  name: "message://appended",
  payload,
});
export const memberChanged = (payload: MemberView): CoreEvent => ({
  name: "member://changed",
  payload,
});
export const activityEvent = (payload: ActivityEvent): CoreEvent => ({
  name: "member://activity",
  payload,
});
export const roomChanged = (payload: RoomSummary): CoreEvent => ({
  name: "room://changed",
  payload,
});
export const providersChanged = (payload: ProviderStatus[]): CoreEvent => ({
  name: "providers://changed",
  payload,
});

/**
 * Lets each waiting promise callback run. The fake core and the controller use
 * only promises, no timers, so this drains each chain of the code under test.
 * It waits on no clock. The suite passes with 4 turns of the microtask queue
 * and fails with 2, so 100 turns give a wide margin.
 */
export async function flushPromises(): Promise<void> {
  for (let turn = 0; turn < 100; turn += 1) {
    await Promise.resolve();
  }
}

/** A promise with its `resolve` and `reject`, so that a test decides when a command answers. */
export type Deferred<T> = {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason: unknown) => void;
};

export function deferred<T>(): Deferred<T> {
  let resolve: (value: T) => void = () => undefined;
  let reject: (reason: unknown) => void = () => undefined;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
