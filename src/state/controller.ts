// The link between the reducer and the core. The controller keeps the state of
// the UI, feeds the reducer from the commands and the events, starts the reads
// that the state needs, and sends the actions of the user. It calls the core
// only through `CoreApi`, which is `src/core/commands.ts` and
// `src/core/events.ts` in the app and a fake in tests.
//
// The reads of the active room are one state machine (design 8.3):
//
//   room part   | read in flight      | error           | the controller then
//   ------------|---------------------|-----------------|---------------------------------
//   no room     | none                | none            | reads the room (get_room, read_messages)
//   no room     | room read           | -               | waits
//   no room     | none                | room error      | waits for `reload`
//   fresh       | -                   | -               | nothing
//   stale       | none                | none            | reads the missing messages
//   stale       | room or messages    | -               | waits; it checks again when the read ends
//   stale       | none                | messages error  | waits for `reload`
//
// The controller checks this table after each change of the state and after
// each read ends. It does not use a React render to see a change, so a
// change that a render would merge (for example `stale` true, then false,
// then true in one task) is never lost.

import type { AppInfo } from "../bindings/AppInfo";
import type { MessageDraft } from "../bindings/MessageDraft";
import type { MessageView } from "../bindings/MessageView";
import type { NewRoom } from "../bindings/NewRoom";
import type { PostReceipt } from "../bindings/PostReceipt";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RoomSnapshot } from "../bindings/RoomSnapshot";
import type { RoomSummary } from "../bindings/RoomSummary";
import { CoreError, toCoreError } from "../core/errors";
import type { CoreEvent } from "../core/events";
import { EventGate } from "./gate";
import { type Action, initialState, type ReadName, reduce, type UiState } from "./reducer";

/** The commands and the events that the UI uses. */
export type CoreApi = {
  appInfo(): Promise<AppInfo>;
  listProviders(refresh: boolean): Promise<ProviderStatus[]>;
  listRooms(): Promise<RoomSummary[]>;
  createRoom(spec: NewRoom): Promise<RoomSnapshot>;
  getRoom(roomId: string): Promise<RoomSnapshot>;
  readMessages(
    roomId: string,
    afterSeq: number | null,
    limit: number | null,
  ): Promise<MessageView[]>;
  postMessage(roomId: string, draft: MessageDraft): Promise<PostReceipt>;
  retryMember(memberId: string): Promise<void>;
  onCoreEvent(handler: (event: CoreEvent) => void): Promise<() => void>;
};

/** The actions of the user. Each one rejects with a `CoreError`. */
export type CoreActions = {
  /** Makes the room and shows it. */
  createRoom(spec: NewRoom): Promise<RoomSnapshot>;
  /** Posts a message as the human to the room that the UI shows. */
  postMessage(draft: MessageDraft): Promise<PostReceipt>;
  retryMember(memberId: string): Promise<void>;
  /** Finds and checks each CLI again. */
  refreshProviders(): Promise<void>;
  /** Does each read again that failed. It never rejects: the state holds the errors. */
  reload(): Promise<void>;
};

/** The most messages that one `read_messages` call returns (design 8.2). */
export const READ_LIMIT = 200;

export type CoreController = CoreActions & {
  getState(): UiState;
  /** Calls `listener` after each change of the state. Returns the function that stops it. */
  subscribe(listener: () => void): () => void;
  /** Listens to the events, then reads. Returns the function that stops the listeners. */
  start(): () => void;
  /**
   * Reads each snapshot again: the providers, the rooms, and the room and the
   * last messages of the active room. Call it when the core says that it lost
   * state events (`core://resync`, issue #102). The events that arrive during
   * the reads are held and applied after them.
   */
  resync(): Promise<void>;
};

export type ControllerOptions = {
  /** The page size of `read_messages` after a gap. Tests use a small value. */
  readLimit?: number;
};

/** The part of the state that an event changes. */
type Domain = "providers" | "rooms" | "room";

function domainOf(event: CoreEvent): Domain | null {
  switch (event.name) {
    case "core://ready":
      return null;
    case "providers://changed":
      return "providers";
    case "room://changed":
      return "rooms";
    case "member://changed":
    case "member://activity":
    case "message://appended":
      return "room";
    default:
      // An event that this version does not know is never held.
      return null;
  }
}

export function createCoreController(
  api: CoreApi,
  options: ControllerOptions = {},
): CoreController {
  const readLimit = options.readLimit ?? READ_LIMIT;
  let state = initialState;
  const listeners = new Set<() => void>();
  // One gate for each part of the state, so that a slow read of one part
  // does not hold back the events of another part.
  const gates: Record<Domain, EventGate<CoreEvent>> = {
    providers: new EventGate(),
    rooms: new EventGate(),
    room: new EventGate(),
  };
  /** The token of the `start` call whose listeners exist. `null`: no reads start by themselves. */
  let live: object | null = null;
  let loadingRoom: string | null = null;
  /** A resync came while a room read ran. That read can be older than the lost events. */
  let roomAgain = false;
  let readingMessages: string | null = null;

  function dispatch(action: Action): void {
    const next = reduce(state, action);
    if (next === state) {
      return;
    }
    state = next;
    for (const listener of listeners) {
      listener();
    }
    followUp();
  }

  /** Starts the read that the state needs now (the table at the top of this file). */
  function followUp(): void {
    const roomId = state.activeRoomId;
    if (live === null || roomId === null || loadingRoom !== null || readingMessages !== null) {
      return;
    }
    if (state.room === null) {
      if (state.readErrors.room === null) {
        void loadRoom(roomId);
      }
      return;
    }
    if (state.room.stale && state.readErrors.messages === null) {
      void readMissing(roomId);
    }
  }

  function onEvent(event: CoreEvent): void {
    // Issue #102 adds `core://resync` here: `if (event.name === EVENTS.coreResync) { void resync(); return; }`.
    const domain = domainOf(event);
    if (domain === null || gates[domain].pass(event)) {
      dispatch({ type: "event", event });
    }
  }

  /**
   * Runs `read` while the gates of `domains` hold the events of their part.
   * Then gives the held events to the reducer, after the result of the read.
   */
  async function gated<T>(domains: Domain[], read: () => Promise<T>): Promise<T> {
    for (const domain of domains) {
      gates[domain].open();
    }
    try {
      return await read();
    } finally {
      for (const domain of domains) {
        for (const event of gates[domain].close()) {
          dispatch({ type: "event", event });
        }
      }
    }
  }

  async function track(read: ReadName, run: () => Promise<void>): Promise<void> {
    dispatch({ type: "reading", read });
    try {
      await run();
    } catch (reason: unknown) {
      dispatch({ type: "readFailed", read, error: toCoreError(reason) });
    }
  }

  function loadProviders(): Promise<void> {
    return track("providers", () =>
      gated(["providers"], async () => {
        dispatch({ type: "providers", providers: await api.listProviders(false) });
      }),
    );
  }

  function loadRooms(): Promise<void> {
    return track("rooms", () =>
      gated(["rooms"], async () => {
        dispatch({ type: "rooms", rooms: await api.listRooms() });
      }),
    );
  }

  async function loadRoom(roomId: string): Promise<void> {
    if (loadingRoom !== null) {
      return;
    }
    loadingRoom = roomId;
    try {
      // The snapshot also writes the summary of the room, so the `rooms`
      // gate also holds: a newer `room://changed` then wins.
      await track("room", () =>
        gated(["rooms", "room"], async () => {
          const [snapshot, messages] = await Promise.all([
            api.getRoom(roomId),
            api.readMessages(roomId, null, null),
          ]);
          dispatch({ type: "snapshot", snapshot, messages });
        }),
      );
    } finally {
      loadingRoom = null;
      const again = roomAgain;
      roomAgain = false;
      const activeRoomId = state.activeRoomId;
      if (again && activeRoomId !== null) {
        await loadRoom(activeRoomId);
      } else {
        followUp();
      }
    }
  }

  async function readMissing(roomId: string): Promise<void> {
    if (readingMessages !== null) {
      return;
    }
    readingMessages = roomId;
    try {
      await track("messages", () =>
        gated(["room"], async () => {
          for (;;) {
            if (state.activeRoomId !== roomId || state.room === null) {
              return;
            }
            const afterSeq = state.room.messages.at(-1)?.seq ?? 0;
            const list = await api.readMessages(roomId, afterSeq, readLimit);
            const last = list.at(-1)?.seq ?? afterSeq;
            // A page with fewer items than the limit is the last page. A page
            // that does not go past `afterSeq` is also the last.
            const complete = list.length < readLimit || last <= afterSeq;
            dispatch({ type: "messages", roomId, messages: list, complete });
            // Each read must move the end of the cache, or close the gap. A
            // page that does neither (for example a full page that does not
            // join the cache) comes from a core that does not agree with
            // itself. Stop with an error and let the user read again. Thus
            // the count of reads is at most the count of missing messages
            // plus one.
            const end = state.room?.messages.at(-1)?.seq ?? 0;
            if (end <= afterSeq && (state.room?.stale === true || !complete)) {
              throw new CoreError("internal", `The messages after #${afterSeq} are missing.`);
            }
            if (complete) {
              return;
            }
          }
        }),
      );
    } finally {
      readingMessages = null;
      followUp();
    }
  }

  async function resync(): Promise<void> {
    const reads: Promise<void>[] = [loadProviders(), loadRooms()];
    const roomId = state.activeRoomId;
    if (roomId !== null) {
      if (loadingRoom !== null) {
        roomAgain = true;
      } else {
        reads.push(loadRoom(roomId));
      }
    }
    await Promise.all(reads);
  }

  function start(): () => void {
    const token = {};
    let stopped = false;
    const listening = api.onCoreEvent((event) => {
      if (!stopped) {
        onEvent(event);
      }
    });
    // Listen first, then read: an event that the core sends before the
    // listeners exist is lost. Each command waits until the core has started.
    listening.then(
      () => {
        if (stopped) {
          return;
        }
        live = token;
        api.appInfo().then(
          (info) => dispatch({ type: "core", core: { state: "ready", info } }),
          (reason: unknown) =>
            dispatch({ type: "core", core: { state: "failed", error: toCoreError(reason) } }),
        );
        void loadProviders();
        void loadRooms();
      },
      (reason: unknown) => {
        if (!stopped) {
          dispatch({ type: "core", core: { state: "failed", error: toCoreError(reason) } });
        }
      },
    );
    return () => {
      stopped = true;
      if (live === token) {
        live = null;
      }
      listening.then(
        (stop) => stop(),
        () => undefined,
      );
    };
  }

  async function call<T>(run: () => Promise<T>): Promise<T> {
    try {
      return await run();
    } catch (reason: unknown) {
      throw toCoreError(reason);
    }
  }

  return {
    getState: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    start,
    resync,

    createRoom: (spec) =>
      call(() =>
        gated(["rooms", "room"], async () => {
          const snapshot = await api.createRoom(spec);
          // The events of the new room that arrived during the call are held.
          // The gate gives them to the reducer after this snapshot.
          dispatch({ type: "snapshot", snapshot, messages: [] });
          return snapshot;
        }),
      ),

    postMessage: (draft) =>
      call(() => {
        const roomId = state.activeRoomId;
        if (roomId === null) {
          return Promise.reject(new CoreError("invalid", "No room is open."));
        }
        return api.postMessage(roomId, draft);
      }),

    retryMember: (memberId) => call(() => api.retryMember(memberId)),

    refreshProviders: () =>
      call(async () => {
        dispatch({ type: "providers", providers: await api.listProviders(true) });
      }),

    async reload() {
      const reads: Promise<void>[] = [];
      if (state.readErrors.providers !== null) {
        reads.push(loadProviders());
      }
      if (state.readErrors.rooms !== null) {
        reads.push(loadRooms());
      }
      const roomId = state.activeRoomId;
      if (roomId !== null && state.room === null && state.readErrors.room !== null) {
        reads.push(loadRoom(roomId));
      }
      if (roomId !== null && state.room !== null && state.readErrors.messages !== null) {
        reads.push(readMissing(roomId));
      }
      await Promise.all(reads);
    },
  };
}
