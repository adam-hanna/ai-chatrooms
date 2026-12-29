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
import type { AgentDefaults } from "../bindings/AgentDefaults";
import type { AppInfo } from "../bindings/AppInfo";
import type { ApprovalView } from "../bindings/ApprovalView";
import type { DataInfo } from "../bindings/DataInfo";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { NotificationSettings } from "../bindings/NotificationSettings";
import type { ProviderSettings } from "../bindings/ProviderSettings";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RoomEventView } from "../bindings/RoomEventView";
import type { RoomSettings } from "../bindings/RoomSettings";
import type { RoomSnapshot } from "../bindings/RoomSnapshot";
import type { RoomSummary } from "../bindings/RoomSummary";
import type { TemplateSummary } from "../bindings/TemplateSummary";
import type { TranscriptTurn } from "../bindings/TranscriptTurn";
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
  /**
   * The room events of the room, in `id` order, with no duplicate and no gap
   * (docs/design-m2.md, section 11.3). The snapshot gives the last page of
   * `read_room_events`, `room://event` adds each new event, and the
   * controller puts the older pages before the first one.
   */
  events: RoomEventView[];
  /** `true` when `events` starts at the first room event of the room: no older event exists. */
  eventsFromStart: boolean;
};

/**
 * The main part of the window: the active room, the New room wizard or the
 * settings page (docs/design-m3.md, section 13.3). A UI choice, not core state.
 */
export type View = "room" | "wizard" | "settings";

/** The reads of the core that the hook does. Each one has its own error. */
export type ReadName =
  | "providers"
  | "rooms"
  | "room"
  | "messages"
  | "templates"
  | "approvals"
  | "agentDefaults"
  | "transcript";

/**
 * The transcript of one member (docs/design-m3.md, section 13.3). `turns`
 * are in the order of the core (the oldest first), with no duplicate.
 * `fromStart`: the first turn of the member is in `turns`.
 */
export type TranscriptCache = { memberId: string; turns: TranscriptTurn[]; fromStart: boolean };

/**
 * The values of the settings groups of M4 (docs/design-m4.md, sections 9 and
 * 14.3), by the name of their read. The controller reads them when the
 * settings page opens, not at the start: a group that the core does not
 * build yet gives no error on the other screens.
 */
export type SettingsValues = {
  providerSettings: ProviderSettings;
  notificationSettings: NotificationSettings;
  roomDefaults: RoomSettings;
  dataInfo: DataInfo;
};

/** The name of one read of the M4 settings groups. */
export type SettingsRead = keyof SettingsValues;

/** The names of the M4 settings reads, in the order of the groups of the page. */
export const SETTINGS_READS: readonly SettingsRead[] = [
  "providerSettings",
  "roomDefaults",
  "notificationSettings",
  "dataInfo",
];

export type UiState = {
  core:
    | { state: "starting" }
    | { state: "ready"; info: AppInfo }
    | { state: "failed"; error: CoreError };
  providers: ProviderStatus[];
  /**
   * The summary of each room (docs/design-m2.md, section 11.3). `lastSeq` is
   * kept current from `message://appended` of each room, so the unread count
   * of a room is `lastSeq - readSeq`.
   */
  rooms: Record<string, RoomSummary>;
  /**
   * The highest `seq` of `message://appended` of each room, also of a room
   * whose summary the UI does not have yet. Each summary that a read gives
   * takes at least this `lastSeq`.
   */
  lastSeqs: Record<string, number>;
  /** `true` after the first `list_rooms` result. Before it, the UI does not know if a room exists. */
  roomsLoaded: boolean;
  /** The room that the user chose in the sidebar. */
  activeRoomId: string | null;
  /** The cache of the room `activeRoomId`. `null` until its snapshot arrives. */
  room: RoomCache | null;
  view: View;
  /** The room templates, for the wizard. The controller reads them when the wizard opens. */
  templates: TemplateSummary[];
  /** The last error of each read. A read that succeeds clears its error. */
  readErrors: Record<ReadName, CoreError | null>;
  // M3 (docs/design-m3.md, section 13.3).
  /**
   * The open permission requests of all rooms, the oldest first
   * (`createdAt`, then `id`). `list_approvals` gives the list, and
   * `approval://changed` adds, replaces or removes one row.
   */
  approvals: ApprovalView[];
  /** The defaults for new agents (`get_agent_defaults`). `null` until the first read. */
  agentDefaults: AgentDefaults | null;
  /** The transcript drawer of one member of the active room, or `null` when it is closed. */
  transcript: TranscriptCache | null;
  // M4 (docs/design-m4.md, sections 9 and 14.3). Each one is `null` until
  // its first read.
  /** The API-key opt-in of each provider (`get_provider_settings`). */
  providerSettings: ProviderSettings | null;
  /** The notification toggles (`get_notification_settings`). */
  notificationSettings: NotificationSettings | null;
  /** The guardrail defaults for new rooms (`get_room_defaults`). */
  roomDefaults: RoomSettings | null;
  /** The paths and the size of the data (`get_data_info`). */
  dataInfo: DataInfo | null;
  /**
   * The last error of each M4 settings read. A read that succeeds clears its
   * error. Apart from `readErrors`, so that the reads of M1 to M3 keep their
   * shape.
   */
  settingsErrors: Record<SettingsRead, CoreError | null>;
  /**
   * The change of the provider settings that runs, and the last result of
   * each provider (issue 5.1): the API-key opt-in of one provider, Choose
   * CLI or Use automatic. The controller runs one at a time, and the
   * Providers group blocks each such control meanwhile. The state keeps the
   * result also while the settings page is closed, until the user dismisses
   * it or starts the next change.
   */
  providerChange: ProviderChangeState;
};

/** The kind of one change of the provider settings (issue 5.1). */
export type ProviderChangeKind = "choose" | "clear" | "key-on" | "key-off";

export type ProviderChangeState = {
  /** The change that runs, or `null`. */
  running: { provider: string; kind: ProviderChangeKind } | null;
  /** The result of the last change of each provider. `error: null`: it worked. */
  results: { [provider: string]: { kind: ProviderChangeKind; error: CoreError | null } };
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
      /** The last page of `read_room_events`. Absent: no room events. */
      events?: RoomEventView[];
      /** The page holds the first room event of the room. Absent: `true`. */
      eventsFromStart?: boolean;
      keepOlderFrom?: number | null;
    }
  /**
   * The user chooses a room in the sidebar. Another room drops the cache of
   * the active room: the controller then reads the new room. The view
   * becomes `room`.
   */
  | { type: "select"; roomId: string }
  | { type: "view"; view: View }
  | { type: "templates"; templates: TemplateSummary[] }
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
   * The page of `read_room_events` before the first cached room event. Its
   * events go before that event. `fromStart`: the page holds the first room
   * event of the room.
   */
  | { type: "olderEvents"; roomId: string; events: RoomEventView[]; fromStart: boolean }
  /**
   * A page that reads cached messages again (after a snapshot kept them). It
   * replaces each cached message with the same `seq` and adds none.
   */
  | { type: "refresh"; roomId: string; messages: MessageView[] }
  /** A read starts. It clears the last error of that read. */
  | { type: "reading"; read: ReadName }
  | { type: "readFailed"; read: ReadName; error: CoreError }
  // M3 (docs/design-m3.md, section 13.3).
  /** The result of `list_approvals`: it replaces the list. */
  | { type: "approvals"; approvals: ApprovalView[] }
  /** The result of `get_agent_defaults` or `set_agent_defaults`. */
  | { type: "agentDefaults"; defaults: AgentDefaults }
  /** Opens the transcript drawer of a member. The controller then reads its last page. */
  | { type: "openTranscript"; memberId: string }
  | { type: "closeTranscript" }
  /**
   * A page of `read_transcript`. `older: false`: the last page of the member,
   * which replaces the cached turns that it holds and adds the newer ones.
   * `older: true`: the page before the first cached turn, which goes before it.
   */
  | {
      type: "transcript";
      memberId: string;
      turns: TranscriptTurn[];
      fromStart: boolean;
      older: boolean;
    }
  // M4 (docs/design-m4.md, section 14.3).
  /** The result of an M4 settings read or save. It clears the error of that read. */
  | { type: "settingsValue"; value: SettingsValue }
  /** An M4 settings read starts (`error: null`) or failed. */
  | { type: "settingsError"; read: SettingsRead; error: CoreError | null }
  /** A change of the provider settings starts or ends (issue 5.1). */
  | { type: "providerChangeStart"; provider: string; kind: ProviderChangeKind }
  /** The change ends: its result replaces the result of its provider. */
  | {
      type: "providerChangeEnd";
      provider: string;
      kind: ProviderChangeKind;
      error: CoreError | null;
    }
  /** The user dismisses the result of a provider. */
  | { type: "providerChangeDismiss"; provider: string };

/** One value of an M4 settings read, with its name. */
export type SettingsValue = {
  [Read in SettingsRead]: { read: Read; value: SettingsValues[Read] };
}[SettingsRead];

/** The live text of a member is cut to this count of characters. The newest text stays. */
export const ACTIVITY_TEXT_LIMIT = 4000;

export const initialState: UiState = {
  core: { state: "starting" },
  providers: [],
  rooms: {},
  lastSeqs: {},
  roomsLoaded: false,
  activeRoomId: null,
  room: null,
  view: "room",
  templates: [],
  readErrors: {
    providers: null,
    rooms: null,
    room: null,
    messages: null,
    templates: null,
    approvals: null,
    agentDefaults: null,
    transcript: null,
  },
  approvals: [],
  agentDefaults: null,
  transcript: null,
  providerSettings: null,
  notificationSettings: null,
  roomDefaults: null,
  dataInfo: null,
  settingsErrors: {
    providerSettings: null,
    notificationSettings: null,
    roomDefaults: null,
    dataInfo: null,
  },
  providerChange: { running: null, results: {} },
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
      return reduceSnapshot(
        state,
        action.snapshot,
        action.messages,
        action.events ?? [],
        action.eventsFromStart ?? true,
        action.keepOlderFrom ?? null,
      );
    case "select":
      return reduceSelect(state, action.roomId);
    case "view":
      return state.view === action.view ? state : { ...state, view: action.view };
    case "templates":
      return { ...withReadError(state, "templates", null), templates: action.templates };
    case "messages":
      return reduceMessages(state, action.roomId, action.messages, action.complete);
    case "older":
      return reduceOlder(state, action.roomId, action.messages);
    case "olderEvents":
      return reduceOlderEvents(state, action.roomId, action.events, action.fromStart);
    case "refresh":
      return reduceRefresh(state, action.roomId, action.messages);
    case "reading":
      return withReadError(state, action.read, null);
    case "readFailed":
      return withReadError(state, action.read, action.error);
    case "event":
      return reduceEvent(state, action.event);
    case "approvals":
      return {
        ...withReadError(state, "approvals", null),
        approvals: sortApprovals(action.approvals.filter((item) => item.state === "open")),
      };
    case "agentDefaults":
      return { ...withReadError(state, "agentDefaults", null), agentDefaults: action.defaults };
    case "openTranscript":
      return reduceOpenTranscript(state, action.memberId);
    case "closeTranscript":
      return state.transcript === null
        ? state
        : { ...withReadError(state, "transcript", null), transcript: null };
    case "transcript":
      return reduceTranscript(state, action);
    case "settingsValue":
      return {
        ...withSettingsError(state, action.value.read, null),
        [action.value.read]: action.value.value,
      };
    case "settingsError":
      return withSettingsError(state, action.read, action.error);
    case "providerChangeStart":
      // A new change clears each older result.
      return {
        ...state,
        providerChange: { running: { provider: action.provider, kind: action.kind }, results: {} },
      };
    case "providerChangeEnd":
      return {
        ...state,
        providerChange: {
          running: null,
          results: {
            ...state.providerChange.results,
            [action.provider]: { kind: action.kind, error: action.error },
          },
        },
      };
    case "providerChangeDismiss": {
      if (state.providerChange.results[action.provider] === undefined) return state;
      const { [action.provider]: _gone, ...results } = state.providerChange.results;
      return { ...state, providerChange: { ...state.providerChange, results } };
    }
  }
}

function withSettingsError(state: UiState, read: SettingsRead, error: CoreError | null): UiState {
  if (state.settingsErrors[read] === error) {
    return state;
  }
  return { ...state, settingsErrors: { ...state.settingsErrors, [read]: error } };
}

function withReadError(state: UiState, read: ReadName, error: CoreError | null): UiState {
  if (state.readErrors[read] === error) {
    return state;
  }
  return { ...state, readErrors: { ...state.readErrors, [read]: error } };
}

/**
 * The summary `fresh` with the counters of the cache that are newer.
 * `lastSeq` and `readSeq` never go back in the core, so the larger value is
 * always the newer one. A summary that a read gave can be older than the last
 * `message://appended` (docs/design-m2.md, 11.3): the event is not held during
 * a read of the rooms.
 */
function mergeSummary(state: UiState, fresh: RoomSummary): RoomSummary {
  const current = state.rooms[fresh.id];
  const lastSeq = Math.max(fresh.lastSeq, current?.lastSeq ?? 0, state.lastSeqs[fresh.id] ?? 0);
  const readSeq = Math.max(fresh.readSeq, current?.readSeq ?? 0);
  return lastSeq === fresh.lastSeq && readSeq === fresh.readSeq
    ? fresh
    : { ...fresh, lastSeq, readSeq };
}

function reduceRooms(state: UiState, list: RoomSummary[]): UiState {
  const rooms: Record<string, RoomSummary> = {};
  for (const room of list) {
    rooms[room.id] = mergeSummary(state, room);
  }
  // With no room chosen, show the first room of `list_rooms` (design 8.3).
  const activeRoomId = state.activeRoomId ?? list[0]?.id ?? null;
  // The first list with no room opens the wizard: the user has a room to make.
  const view: View = !state.roomsLoaded && list.length === 0 ? "wizard" : state.view;
  return {
    ...withReadError(state, "rooms", null),
    rooms,
    roomsLoaded: true,
    activeRoomId,
    view,
    room: activeRoomId === state.activeRoomId ? state.room : null,
  };
}

function reduceSelect(state: UiState, roomId: string): UiState {
  if (state.activeRoomId === roomId) {
    return state.view === "room" ? state : { ...state, view: "room" };
  }
  // The controller keeps a cache of the active room only (docs/design-m2.md,
  // 11.3). Drop it, and the errors of its reads. The transcript drawer shows
  // a member of the active room, so it closes too.
  let next = withReadError(state, "room", null);
  next = withReadError(next, "messages", null);
  next = withReadError(next, "transcript", null);
  return { ...next, activeRoomId: roomId, room: null, view: "room", transcript: null };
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
  eventList: RoomEventView[],
  eventsFromStart: boolean,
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
    rooms: { ...state.rooms, [roomId]: mergeSummary(state, snapshot.room) },
    activeRoomId: roomId,
    // The drawer shows a member of the active room only.
    transcript: state.activeRoomId === roomId ? state.transcript : null,
    room: {
      members,
      messages,
      activity,
      stale: gap,
      events: sortEvents(eventList.filter((event) => event.roomId === roomId)),
      eventsFromStart,
    },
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
 * `true` when the core can have a room event that the timeline can show and
 * the cache does not hold (docs/design-m2.md, 11.3). The timeline shows each
 * event with `atSeq` at least the `seq` before the first cached message (with
 * no message, each event). `atSeq` never goes down in `id` order, so the
 * events before a cached event with a smaller `atSeq` are not needed.
 * `firstSeq`: the first message to cover, by default the first cached one.
 */
export function eventsMissing(
  room: RoomCache,
  firstSeq: number = room.messages[0]?.seq ?? 1,
): boolean {
  const first = room.events[0];
  if (room.eventsFromStart || first === undefined) {
    return false;
  }
  return first.atSeq >= firstSeq - 1;
}

/**
 * Puts a page of older room events before the first cached event. The page
 * is the last events before that event, so it joins the cache with no gap.
 * An event of the page that is not older than the first cached event is
 * dropped.
 */
function reduceOlderEvents(
  state: UiState,
  roomId: string,
  list: RoomEventView[],
  fromStart: boolean,
): UiState {
  const room = state.room;
  if (room === null || state.activeRoomId !== roomId) {
    return state;
  }
  const first = room.events[0]?.id ?? Number.POSITIVE_INFINITY;
  const older = sortEvents(list.filter((event) => event.roomId === roomId && event.id < first));
  if (older.length === 0 && room.eventsFromStart === fromStart) {
    return state;
  }
  return {
    ...state,
    room: { ...room, events: [...older, ...room.events], eventsFromStart: fromStart },
  };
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
      return reduceRoomEvent(state, event.payload);
    case "approval://changed":
      return reduceApprovalChanged(state, event.payload);
    case "room://deleted":
      return reduceRoomDeleted(state, event.payload.roomId);
  }
}

/**
 * `room://deleted` (docs/design-m4.md, sections 8.3 and 14.2): the room, its
 * summary, its requests and, for the active room, its members, messages,
 * events and the transcript drawer go. When the UI shows that room, it shows
 * the next room, or the New room wizard when no room is left.
 */
function reduceRoomDeleted(state: UiState, roomId: string): UiState {
  const known =
    roomId in state.rooms ||
    roomId in state.lastSeqs ||
    state.activeRoomId === roomId ||
    state.approvals.some((item) => item.roomId === roomId);
  if (!known) {
    return state;
  }
  const rooms = { ...state.rooms };
  delete rooms[roomId];
  const lastSeqs = { ...state.lastSeqs };
  delete lastSeqs[roomId];
  const approvals = state.approvals.filter((item) => item.roomId !== roomId);
  if (state.activeRoomId !== roomId) {
    return { ...state, rooms, lastSeqs, approvals };
  }
  const nextRoom = Object.keys(rooms)[0] ?? null;
  let next = withReadError(state, "room", null);
  next = withReadError(next, "messages", null);
  next = withReadError(next, "transcript", null);
  return {
    ...next,
    rooms,
    lastSeqs,
    approvals,
    activeRoomId: nextRoom,
    room: null,
    transcript: null,
    view: nextRoom === null && state.view === "room" ? "wizard" : state.view,
  };
}

/** Sorts the requests the oldest first (`createdAt`, then `id`) and removes duplicates: a later item wins. */
function sortApprovals(list: ApprovalView[]): ApprovalView[] {
  const byId = new Map<string, ApprovalView>();
  for (const item of list) {
    byId.set(item.id, item);
  }
  return [...byId.values()].sort((a, b) =>
    a.createdAt === b.createdAt
      ? a.id < b.id
        ? -1
        : a.id > b.id
          ? 1
          : 0
      : a.createdAt - b.createdAt,
  );
}

/**
 * `approval://changed` (docs/design-m3.md, section 13.3): a request in
 * `open` is added, or replaces the row with its `id`. Each other state
 * (allowed, denied, closed) removes the row. The reducer does not remove a
 * row for any other reason: the tray shows what the core says.
 */
function reduceApprovalChanged(state: UiState, approval: ApprovalView): UiState {
  const index = state.approvals.findIndex((item) => item.id === approval.id);
  if (approval.state !== "open") {
    if (index === -1) {
      return state;
    }
    return { ...state, approvals: state.approvals.filter((item) => item.id !== approval.id) };
  }
  if (index !== -1) {
    const approvals = state.approvals.slice();
    approvals[index] = approval;
    return { ...state, approvals: sortApprovals(approvals) };
  }
  return { ...state, approvals: sortApprovals([...state.approvals, approval]) };
}

function reduceOpenTranscript(state: UiState, memberId: string): UiState {
  if (state.transcript?.memberId === memberId) {
    return state;
  }
  return {
    ...withReadError(state, "transcript", null),
    transcript: { memberId, turns: [], fromStart: false },
  };
}

/**
 * Merges a page of `read_transcript` into the transcript of its member. A
 * page of another member (the drawer changed meanwhile) is dropped.
 *
 * The last page (`older: false`) replaces each cached turn with the same
 * `id` and adds the newer turns. The cached turns before the page stay only
 * when the page joins them (it holds at least one cached turn), so that the
 * list has no gap. Else the page replaces the cache.
 *
 * An older page (`older: true`) goes before the first cached turn. Only the
 * turns that the cache does not hold go in.
 */
function reduceTranscript(
  state: UiState,
  action: Extract<Action, { type: "transcript" }>,
): UiState {
  const current = state.transcript;
  if (current === null || current.memberId !== action.memberId) {
    return state;
  }
  const next = withReadError(state, "transcript", null);
  if (action.older) {
    const cachedIds = new Set(current.turns.map((turn) => turn.id));
    const older = action.turns.filter((turn) => !cachedIds.has(turn.id));
    return {
      ...next,
      transcript: {
        ...current,
        turns: [...older, ...current.turns],
        fromStart: action.fromStart,
      },
    };
  }
  const first = action.turns[0];
  if (first === undefined) {
    // The member has no turn.
    return { ...next, transcript: { ...current, turns: [], fromStart: true } };
  }
  // The page is the last turns of the member, so a cached turn that is older
  // than its first turn stays only when the cache holds that first turn.
  const firstIndex = current.turns.findIndex((turn) => turn.id === first.id);
  const joins = firstIndex !== -1;
  const turns = joins ? [...current.turns.slice(0, firstIndex), ...action.turns] : action.turns;
  const fromStart = joins ? current.fromStart || action.fromStart : action.fromStart;
  return { ...next, transcript: { ...current, turns, fromStart } };
}

function reduceRoomChanged(state: UiState, summary: RoomSummary): UiState {
  const rooms = { ...state.rooms, [summary.id]: mergeSummary(state, summary) };
  // A room that appears while the UI shows no room becomes the active room,
  // and it replaces the wizard that the empty list opened: the list was older
  // than the room. The hook then reads its snapshot. Before the first
  // `list_rooms` result, that result decides.
  if (state.roomsLoaded && state.activeRoomId === null) {
    return { ...state, rooms, activeRoomId: summary.id, room: null, view: "room" };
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

/** Sorts room events by `id` and removes duplicates: a later item replaces an earlier one. */
function sortEvents(list: RoomEventView[]): RoomEventView[] {
  const byId = new Map<number, RoomEventView>();
  for (const event of list) {
    byId.set(event.id, event);
  }
  return [...byId.values()].sort((a, b) => a.id - b.id);
}

function reduceRoomEvent(state: UiState, event: RoomEventView): UiState {
  const room = state.room;
  // A room event of another room is dropped (docs/design-m2.md, 11.3).
  if (room === null || event.roomId !== state.activeRoomId) {
    return state;
  }
  const last = room.events.at(-1);
  const events =
    last === undefined || last.id < event.id
      ? [...room.events, event]
      : sortEvents([...room.events, event]);
  return { ...state, room: { ...room, events } };
}

/**
 * Raises `lastSeq` of the summary of the room of `message` (each room,
 * docs/design-m2.md, 11.3). An event of an older message changes nothing.
 */
function raiseLastSeq(state: UiState, message: MessageView): UiState {
  const roomId = message.roomId;
  if ((state.lastSeqs[roomId] ?? 0) >= message.seq) {
    return state;
  }
  const lastSeqs = { ...state.lastSeqs, [roomId]: message.seq };
  const current = state.rooms[roomId];
  if (current === undefined || current.lastSeq >= message.seq) {
    return { ...state, lastSeqs };
  }
  return {
    ...state,
    lastSeqs,
    rooms: { ...state.rooms, [roomId]: { ...current, lastSeq: message.seq } },
  };
}

function reduceMessageAppended(state: UiState, message: MessageView): UiState {
  return appendToRoom(raiseLastSeq(state, message), message);
}

function appendToRoom(state: UiState, message: MessageView): UiState {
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
  plan: "none",
  // #490: the thinking summary of the vendor. The members panel does not show it.
  thinking: "agent",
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
    // #459, issue 5 (b): a plan row was written; the activity has no text.
    // #490: the panel shows the text of the agent, not its thinking.
    case "plan":
    case "thinking":
      return base;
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
