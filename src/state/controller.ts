// The link between the reducer and the core. It reads the state of the core,
// feeds the reducer from the commands and the events, and sends the actions of
// the user. It calls the core only through `CoreApi`, which is
// `src/core/commands.ts` and `src/core/events.ts` in the app and a fake in tests.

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
import type { Action, ReadName, UiState } from "./reducer";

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
  /** Listens to the events, then reads. Returns the function that stops the listeners. */
  start(): () => void;
  /** Reads the snapshot of the active room, when the state has none. */
  loadRoom(roomId: string): Promise<void>;
  /** Reads the messages after the last cached `seq`, until no message is missing. */
  readMissing(roomId: string): Promise<void>;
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
  }
}

export function createCoreController(
  api: CoreApi,
  dispatch: (action: Action) => void,
  getState: () => UiState,
): CoreController {
  // One gate for each part of the state, so that a slow read of one part
  // does not hold back the events of another part.
  const gates: Record<Domain, EventGate<CoreEvent>> = {
    providers: new EventGate(),
    rooms: new EventGate(),
    room: new EventGate(),
  };
  let loadingRoom: string | null = null;
  let readingMessages = false;

  function onEvent(event: CoreEvent): void {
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
    if (loadingRoom === roomId) {
      return;
    }
    loadingRoom = roomId;
    try {
      await track("room", () =>
        gated(["room"], async () => {
          const [snapshot, messages] = await Promise.all([
            api.getRoom(roomId),
            api.readMessages(roomId, null, null),
          ]);
          dispatch({ type: "snapshot", snapshot, messages });
        }),
      );
    } finally {
      loadingRoom = null;
    }
  }

  async function readMissing(roomId: string): Promise<void> {
    if (readingMessages) {
      return;
    }
    readingMessages = true;
    try {
      await track("messages", () =>
        gated(["room"], async () => {
          let afterSeq = getState().room?.messages.at(-1)?.seq ?? 0;
          for (;;) {
            const list = await api.readMessages(roomId, afterSeq, READ_LIMIT);
            dispatch({ type: "messages", roomId, messages: list });
            const last = list.at(-1);
            if (list.length < READ_LIMIT || last === undefined) {
              return;
            }
            afterSeq = last.seq;
          }
        }),
      );
    } finally {
      readingMessages = false;
    }
  }

  function start(): () => void {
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
    start,
    loadRoom,
    readMissing,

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
        const roomId = getState().activeRoomId;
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
      const state = getState();
      const reads: Promise<void>[] = [];
      if (state.readErrors.providers !== null) {
        reads.push(loadProviders());
      }
      if (state.readErrors.rooms !== null) {
        reads.push(loadRooms());
      }
      if (state.activeRoomId !== null && state.room === null) {
        reads.push(loadRoom(state.activeRoomId));
      }
      if (state.activeRoomId !== null && state.room?.stale === true) {
        reads.push(readMissing(state.activeRoomId));
      }
      await Promise.all(reads);
    },
  };
}
