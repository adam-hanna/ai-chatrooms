// A fake core for the tests of the hook and the components. Each command
// returns a promise that the test resolves or rejects when it wants. The app
// does not import this file.

import type { AppInfo } from "../bindings/AppInfo";
import type { MessageDraft } from "../bindings/MessageDraft";
import type { MessageView } from "../bindings/MessageView";
import type { NewRoom } from "../bindings/NewRoom";
import type { PostReceipt } from "../bindings/PostReceipt";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RoomSnapshot } from "../bindings/RoomSnapshot";
import type { RoomSummary } from "../bindings/RoomSummary";
import type { CoreEvent } from "../core/events";
import type { CoreApi } from "./controller";
import { type Deferred, deferred } from "./testing";

export const INFO: AppInfo = { name: "Test App", version: "1.2.3", schemaVersion: 2 };

type Calls = {
  appInfo: [];
  listProviders: [refresh: boolean];
  listRooms: [];
  createRoom: [spec: NewRoom];
  getRoom: [roomId: string];
  readMessages: [roomId: string, afterSeq: number | null, limit: number | null];
  postMessage: [roomId: string, draft: MessageDraft];
  retryMember: [memberId: string];
};

type Results = {
  appInfo: AppInfo;
  listProviders: ProviderStatus[];
  listRooms: RoomSummary[];
  createRoom: RoomSnapshot;
  getRoom: RoomSnapshot;
  readMessages: MessageView[];
  postMessage: PostReceipt;
  retryMember: undefined;
};

export type CommandName = keyof Calls;

type Pending<Name extends CommandName> = { args: Calls[Name]; reply: Deferred<Results[Name]> };

export class FakeCore {
  /** Each step in order: `listen`, `listening` (the listeners exist), then each command name. */
  readonly log: string[] = [];
  private handler: ((event: CoreEvent) => void) | null = null;
  private listening: Deferred<() => void> = deferred();
  private pending: { [Name in CommandName]: Pending<Name>[] } = {
    appInfo: [],
    listProviders: [],
    listRooms: [],
    createRoom: [],
    getRoom: [],
    readMessages: [],
    postMessage: [],
    retryMember: [],
  };
  unlistened = false;

  readonly api: CoreApi = {
    onCoreEvent: (handler) => {
      this.log.push("listen");
      this.handler = handler;
      return this.listening.promise;
    },
    appInfo: () => this.call("appInfo"),
    listProviders: (refresh) => this.call("listProviders", refresh),
    listRooms: () => this.call("listRooms"),
    createRoom: (spec) => this.call("createRoom", spec),
    getRoom: (roomId) => this.call("getRoom", roomId),
    readMessages: (roomId, afterSeq, limit) => this.call("readMessages", roomId, afterSeq, limit),
    postMessage: (roomId, draft) => this.call("postMessage", roomId, draft),
    retryMember: (memberId) => this.call("retryMember", memberId),
  };

  private call<Name extends CommandName>(name: Name, ...args: Calls[Name]): Promise<Results[Name]> {
    this.log.push(name);
    const reply = deferred<Results[Name]>();
    this.pending[name].push({ args, reply });
    return reply.promise;
  }

  /** The listeners now exist. */
  listen(): void {
    this.log.push("listening");
    this.listening.resolve(() => {
      this.unlistened = true;
    });
  }

  /** The listeners could not be made. */
  failListen(reason: unknown): void {
    this.listening.reject(reason);
  }

  /** The core sends an event. Only a listener that exists gets it. */
  emit(event: CoreEvent): void {
    this.handler?.(event);
  }

  /** The calls of a command that wait for an answer, oldest first. */
  calls<Name extends CommandName>(name: Name): Calls[Name][] {
    return this.pending[name].map((item) => item.args);
  }

  /** Answers the oldest waiting call of a command. */
  resolve<Name extends CommandName>(name: Name, value: Results[Name]): void {
    this.take(name).reply.resolve(value);
  }

  /** Rejects the oldest waiting call of a command. */
  reject(name: CommandName, reason: unknown): void {
    this.take(name).reply.reject(reason);
  }

  private take<Name extends CommandName>(name: Name): Pending<Name> {
    const item = this.pending[name].shift();
    if (item === undefined) {
      throw new Error(`no call of ${name} waits for an answer`);
    }
    return item;
  }
}
