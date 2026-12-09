// The state of the UI (docs/design.md, section 8.3).
//
// The UI holds no source of truth. This reducer builds a cache from the
// snapshots and the events of the core. It is pure: it imports no React and no
// Tauri code at run time, and it never computes the state of a member or a room.
//
// "Listen first, then read": the controller (controller.ts) listens to the
// events before it reads, holds back the events that arrive during a read, and
// gives them to the reducer after the result of the read. The reducer also accepts an event
// that arrives before the first snapshot. It keeps the parts that need no room
// and ignores the parts of a room that it does not show.

import type { ActivityEvent } from "../bindings/ActivityEvent";
import type { ActivityKind } from "../bindings/ActivityKind";
import type { AppInfo } from "../bindings/AppInfo";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RoomSnapshot } from "../bindings/RoomSnapshot";
import type { RoomSummary } from "../bindings/RoomSummary";
import { shortenHomePaths } from "../core/coreText";
import type { CoreError } from "../core/errors";
import type { CoreEvent } from "../core/events";

/** The live activity of one member: the text and the tool of its current turn. */
export type MemberActivity = { turnId: string | null; text: string; tool: string | null };

/** The cache of the room that the UI shows. */
export type RoomCache = {
  members: Record<string, MemberView>;
  /** In `seq` order, with no gap and no duplicate. */
  messages: MessageView[];
  activity: Record<string, MemberActivity>;
  /** A gap in `seq` was seen. The hook reads the messages again. */
  stale: boolean;
};

/** The reads of the core that the hook does. Each one has its own error. */
export type ReadName = "providers" | "rooms" | "room" | "messages";

export type UiState = {
  core:
    | { state: "starting" }
    | { state: "ready"; info: AppInfo }
    | { state: "failed"; error: CoreError };
  providers: ProviderStatus[];
  rooms: Record<string, RoomSummary>;
  /** `true` after the first `list_rooms` result. Before it, the UI does not know if a room exists. */
  roomsLoaded: boolean;
  activeRoomId: string | null;
  /** The cache of the room `activeRoomId`. `null` until its snapshot arrives. */
  room: RoomCache | null;
  /** The last error of each read. A read that succeeds clears its error. */
  readErrors: Record<ReadName, CoreError | null>;
};

export type Action =
  /**
   * A snapshot of a room. `keepOlderFrom`: keep the cached messages from this
   * `seq` up to the page when they join it (older pages that the user loaded);
   * absent or `null`: keep none (design 8.3).
   */
  | {
      type: "snapshot";
      snapshot: RoomSnapshot;
      messages: MessageView[];
      keepOlderFrom?: number | null;
    }
  | { type: "event"; event: CoreEvent }
  | { type: "rooms"; rooms: RoomSummary[] }
  | { type: "providers"; providers: ProviderStatus[] }
  | { type: "core"; core: UiState["core"] }
  /**
   * One page of `read_messages` after a gap: merge it into the cache.
   * `complete: false` means that more messages can follow this page, so
   * `stale` stays set until the last page.
   */
  | { type: "messages"; roomId: string; messages: MessageView[]; complete: boolean }
  /**
   * A page of older messages (the user asked for it). The messages that join
   * the first cached message with no gap go before it. `stale` does not change.
   */
  | { type: "older"; roomId: string; messages: MessageView[] }
  /**
   * A page that reads cached messages again (after a snapshot kept them). It
   * replaces each cached message with the same `seq` and adds none.
   */
  | { type: "refresh"; roomId: string; messages: MessageView[] }
  /** A read starts. It clears the last error of that read. */
  | { type: "reading"; read: ReadName }
  | { type: "readFailed"; read: ReadName; error: CoreError };

/** The live text of a member is cut to this count of characters. The newest text stays. */
export const ACTIVITY_TEXT_LIMIT = 4000;

export const initialState: UiState = {
  core: { state: "starting" },
  providers: [],
  rooms: {},
  roomsLoaded: false,
  activeRoomId: null,
  room: null,
  readErrors: { providers: null, rooms: null, room: null, messages: null },
};

export function reduce(state: UiState, action: Action): UiState {
  switch (action.type) {
    case "core":
      return { ...state, core: action.core };
    case "providers":
      return { ...withReadError(state, "providers", null), providers: action.providers };
    case "rooms":
      return reduceRooms(state, action.rooms);
    case "snapshot":
      return reduceSnapshot(state, action.snapshot, action.messages, action.keepOlderFrom ?? null);
    case "messages":
      return reduceMessages(state, action.roomId, action.messages, action.complete);
    case "older":
      return reduceOlder(state, action.roomId, action.messages);
    case "refresh":
      return reduceRefresh(state, action.roomId, action.messages);
    case "reading":
      return withReadError(state, action.read, null);
    case "readFailed":
      return withReadError(state, action.read, action.error);
    case "event":
      return reduceEvent(state, action.event);
  }
}

function withReadError(state: UiState, read: ReadName, error: CoreError | null): UiState {
  if (state.readErrors[read] === error) {
    return state;
  }
  return { ...state, readErrors: { ...state.readErrors, [read]: error } };
}

function reduceRooms(state: UiState, list: RoomSummary[]): UiState {
  const rooms: Record<string, RoomSummary> = {};
  for (const room of list) {
    rooms[room.id] = room;
  }
  // M1 shows one room: the first room of `list_rooms` (design 8.3).
  const activeRoomId = state.activeRoomId ?? list[0]?.id ?? null;
  return {
    ...withReadError(state, "rooms", null),
    rooms,
    roomsLoaded: true,
    activeRoomId,
    room: activeRoomId === state.activeRoomId ? state.room : null,
  };
}

/**
 * The page of a snapshot as the cache takes it: the messages of the room, in
 * `seq` order, the run with no gap that holds the newest message.
 */
export function pageRun(list: MessageView[], roomId: string): MessageView[] {
  return contiguous(
    list.filter((message) => message.roomId === roomId),
    null,
  ).messages;
}

function reduceSnapshot(
  state: UiState,
  snapshot: RoomSnapshot,
  list: MessageView[],
  keepOlderFrom: number | null,
): UiState {
  const roomId = snapshot.room.id;
  const members: Record<string, MemberView> = {};
  for (const member of snapshot.members) {
    members[member.id] = member;
  }
  // A new snapshot of the same room keeps the live activity of its members.
  const previous = state.activeRoomId === roomId ? state.room : null;
  const activity: Record<string, MemberActivity> = {};
  if (previous !== null) {
    for (const [memberId, value] of Object.entries(previous.activity)) {
      if (memberId in members) {
        activity[memberId] = value;
      }
    }
  }
  // The snapshot replaces the message cache with its page (design 8.2). It
  // keeps the cached messages from `keepOlderFrom` (older pages that the user
  // loaded; the controller sets it and caps it) only when they join the page
  // with no gap; the controller then reads them again, because an older
  // message can have a lost change (`failedFor`).
  const page = contiguous(
    list.filter((message) => message.roomId === roomId),
    null,
  );
  const pageFirst = page.messages[0]?.seq;
  const older =
    previous === null || pageFirst === undefined || keepOlderFrom === null
      ? []
      : previous.messages.filter(
          (message) => message.seq >= keepOlderFrom && message.seq < pageFirst,
        );
  const joins = older.length > 0 && older.at(-1)?.seq === (pageFirst ?? 0) - 1;
  const messages = joins ? [...older, ...page.messages] : page.messages;
  const gap = page.gap;
  let next = withReadError(state, "room", null);
  next = withReadError(next, "messages", null);
  return {
    ...next,
    rooms: { ...state.rooms, [roomId]: snapshot.room },
    activeRoomId: roomId,
    room: { members, messages, activity, stale: gap },
  };
}

function reduceMessages(
  state: UiState,
  roomId: string,
  list: MessageView[],
  complete: boolean,
): UiState {
  const room = state.room;
  if (room === null || state.activeRoomId !== roomId) {
    return state;
  }
  const anchor = room.messages.at(-1)?.seq ?? null;
  const { messages, gap } = contiguous(
    [...room.messages, ...list.filter((message) => message.roomId === roomId)],
    anchor,
  );
  return {
    ...withReadError(state, "messages", null),
    room: { ...room, messages, stale: gap || !complete },
  };
}

function reduceRefresh(state: UiState, roomId: string, list: MessageView[]): UiState {
  const room = state.room;
  if (room === null || state.activeRoomId !== roomId) {
    return state;
  }
  const bySeq = new Map<number, MessageView>();
  for (const message of list) {
    if (message.roomId === roomId) {
      bySeq.set(message.seq, message);
    }
  }
  let changed = false;
  const messages = room.messages.map((message) => {
    const fresh = bySeq.get(message.seq);
    if (fresh === undefined || fresh === message) {
      return message;
    }
    changed = true;
    return fresh;
  });
  return changed ? { ...state, room: { ...room, messages } } : state;
}

function reduceOlder(state: UiState, roomId: string, list: MessageView[]): UiState {
  const room = state.room;
  const first = room?.messages[0]?.seq;
  if (room === null || first === undefined || state.activeRoomId !== roomId) {
    return state;
  }
  const bySeq = new Map<number, MessageView>();
  for (const message of list) {
    if (message.roomId === roomId && message.seq < first) {
      bySeq.set(message.seq, message);
    }
  }
  const older: MessageView[] = [];
  for (let seq = first - 1; bySeq.has(seq); seq -= 1) {
    const message = bySeq.get(seq);
    if (message !== undefined) {
      older.push(message);
    }
  }
  if (older.length === 0) {
    return state;
  }
  older.reverse();
  return { ...state, room: { ...room, messages: [...older, ...room.messages] } };
}

/**
 * Sorts the messages by `seq` and removes duplicates: a later item replaces an
 * earlier item with the same `seq`. Returns the run with no gap that holds
 * `anchor` (with no anchor, the run that holds the newest message). `gap` is
 * `true` when the input has a newer message that the run does not hold.
 */
function contiguous(
  list: MessageView[],
  anchor: number | null,
): { messages: MessageView[]; gap: boolean } {
  const bySeq = new Map<number, MessageView>();
  for (const message of list) {
    bySeq.set(message.seq, message);
  }
  if (bySeq.size === 0) {
    return { messages: [], gap: false };
  }
  let newest = Number.NEGATIVE_INFINITY;
  for (const seq of bySeq.keys()) {
    newest = Math.max(newest, seq);
  }
  const start = anchor !== null && bySeq.has(anchor) ? anchor : newest;
  let first = start;
  while (bySeq.has(first - 1)) {
    first -= 1;
  }
  let last = start;
  while (bySeq.has(last + 1)) {
    last += 1;
  }
  const messages: MessageView[] = [];
  for (let seq = first; seq <= last; seq += 1) {
    const message = bySeq.get(seq);
    if (message !== undefined) {
      messages.push(message);
    }
  }
  return { messages, gap: newest > last };
}

function reduceEvent(state: UiState, event: CoreEvent): UiState {
  switch (event.name) {
    case "core://ready":
      return { ...state, core: { state: "ready", info: event.payload } };
    case "providers://changed":
      return reduce(state, { type: "providers", providers: event.payload });
    case "room://changed":
      return reduceRoomChanged(state, event.payload);
    case "member://changed":
      return reduceMemberChanged(state, event.payload);
    case "message://appended":
      return reduceMessageAppended(state, event.payload);
    case "member://activity":
      return reduceActivity(state, event.payload);
    case "core://resync":
      // The controller reads each snapshot again. The event itself changes no state.
      return state;
    case "room://event":
      // M2 wave 0 (#213): the timeline of room events comes in a later issue.
      return state;
  }
}

function reduceRoomChanged(state: UiState, summary: RoomSummary): UiState {
  const rooms = { ...state.rooms, [summary.id]: summary };
  // A room that appears while the UI shows no room becomes the active room.
  // The hook then reads its snapshot. Before the first `list_rooms` result,
  // that result decides.
  if (state.roomsLoaded && state.activeRoomId === null) {
    return { ...state, rooms, activeRoomId: summary.id, room: null };
  }
  return { ...state, rooms };
}

function reduceMemberChanged(state: UiState, member: MemberView): UiState {
  const room = state.room;
  if (room === null || member.roomId !== state.activeRoomId) {
    return state;
  }
  return { ...state, room: { ...room, members: { ...room.members, [member.id]: member } } };
}

function reduceMessageAppended(state: UiState, message: MessageView): UiState {
  const room = state.room;
  if (room === null || message.roomId !== state.activeRoomId) {
    return state;
  }
  const last = room.messages.at(-1)?.seq ?? 0;
  if (message.seq === last + 1) {
    return { ...state, room: { ...room, messages: [...room.messages, message] } };
  }
  if (message.seq > last + 1) {
    // A gap: an event was lost. Keep the list with no gap and read again.
    return room.stale ? state : { ...state, room: { ...room, stale: true } };
  }
  // A message that the cache has: the event replaces it (for example a new
  // `failedFor`). A message older than the cache is not shown.
  const index = room.messages.findIndex((item) => item.seq === message.seq);
  if (index === -1) {
    return state;
  }
  const messages = room.messages.slice();
  messages[index] = message;
  return { ...state, room: { ...room, messages } };
}

function reduceActivity(state: UiState, event: ActivityEvent): UiState {
  const room = state.room;
  if (room === null || event.roomId !== state.activeRoomId) {
    return state;
  }
  const current = room.activity[event.memberId] ?? { turnId: null, text: "", tool: null };
  return {
    ...state,
    room: {
      ...room,
      activity: { ...room.activity, [event.memberId]: nextActivity(current, event) },
    },
  };
}

/**
 * The source of the `text` of each activity kind (issue #147). The text of an
 * agent (`text`) is content of the agent: it stays as it is. The text of an
 * `error` comes from the core: a driver error, for example the result text of
 * a failed turn or the last line of stderr of a CLI. It can hold a home
 * directory, so the reducer gives each home directory as `~`. A kind with
 * `none` has no text. A new kind in the bindings fails the type check here
 * until it has a source.
 */
export const ACTIVITY_TEXT_SOURCE: Record<ActivityKind, "agent" | "core" | "none"> = {
  turn_started: "none",
  text: "agent",
  tool_call: "none",
  tool_result: "none",
  turn_completed: "none",
  error: "core",
};

/** The text of an activity event, as the UI keeps it. */
function activityText(event: ActivityEvent): string {
  const text = event.text ?? "";
  return ACTIVITY_TEXT_SOURCE[event.kind] === "core" ? shortenHomePaths(text) : text;
}

function nextActivity(current: MemberActivity, event: ActivityEvent): MemberActivity {
  // An event of another turn starts the text again, also when its
  // `turn_started` was lost.
  const sameTurn =
    event.turnId === null || current.turnId === null || event.turnId === current.turnId;
  const base: MemberActivity = sameTurn
    ? { ...current, turnId: event.turnId ?? current.turnId }
    : { turnId: event.turnId, text: "", tool: null };
  switch (event.kind) {
    case "turn_started":
      return { turnId: event.turnId, text: "", tool: null };
    case "text":
      return { ...base, text: limitText(base.text + activityText(event)) };
    case "tool_call":
      return { ...base, tool: event.tool };
    case "tool_result":
    case "turn_completed":
      return { ...base, tool: null };
    case "error": {
      const text = activityText(event);
      if (text.length === 0) {
        return base;
      }
      const separator = base.text.length === 0 || base.text.endsWith("\n") ? "" : "\n";
      return { ...base, text: limitText(base.text + separator + text) };
    }
  }
}

function limitText(text: string): string {
  return text.length > ACTIVITY_TEXT_LIMIT ? text.slice(text.length - ACTIVITY_TEXT_LIMIT) : text;
}
