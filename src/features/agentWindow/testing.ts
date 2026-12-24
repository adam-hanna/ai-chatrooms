// A fake core for the tests of the agent window (#459). The app does not
// import this file.
//
// Each call waits until the test answers it, so that a test decides the
// order of the answers and of the events.

import type { AgentHeader } from "../../bindings/AgentHeader";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import type { CoreEvent } from "../../core/events";
import { member, ROOM_ID } from "../../state/testing";
import type { AgentWindowApi } from "./controller";

export const MEMBER_ID = "m1";

export function header(change: Partial<AgentHeader> = {}): AgentHeader {
  return {
    member: member(MEMBER_ID, { name: "impl" }),
    roomId: ROOM_ID,
    roomName: "Review loop",
    roomState: "running",
    ...change,
  };
}

export function row(idx: number, kind: TranscriptEvent["kind"], payload: unknown): TranscriptEvent {
  return { idx, kind, payload: JSON.stringify(payload) };
}

export function textRow(idx: number, text: string): TranscriptEvent {
  return row(idx, "text", { text });
}

export type Call =
  | { name: "getAgent"; args: [string] }
  | { name: "readTranscript"; args: [string, string | null, number | null] }
  | { name: "readTurn"; args: [string, string, number | null] }
  | { name: "stopTurn"; args: [string] };

type Waiting = { call: Call; resolve: (value: unknown) => void; reject: (reason: unknown) => void };

/** A fake core: each call waits in `waiting` until the test answers it. */
export class FakeAgentCore {
  readonly log: string[] = [];
  readonly calls: Call[] = [];
  private queue: Waiting[] = [];
  private handler: ((event: CoreEvent) => void) | null = null;
  private listened: (() => void) | null = null;

  readonly api: AgentWindowApi = {
    onCoreEvent: (handler) => {
      this.log.push("listen");
      this.handler = handler;
      return new Promise((resolve) => {
        this.listened = () => resolve(() => this.log.push("unlisten"));
      });
    },
    getAgent: (...args) => this.wait({ name: "getAgent", args }),
    readTranscript: (...args) => this.wait({ name: "readTranscript", args }),
    readTurn: (...args) => this.wait({ name: "readTurn", args }),
    stopTurn: (...args) => this.wait({ name: "stopTurn", args }),
  };

  private wait<T>(call: Call): Promise<T> {
    this.log.push(call.name);
    this.calls.push(call);
    return new Promise<T>((resolve, reject) => {
      this.queue.push({ call, resolve: resolve as (value: unknown) => void, reject });
    });
  }

  /** The listeners exist: the `onCoreEvent` promise resolves. */
  listen(): void {
    this.listened?.();
  }

  /** Sends an event of the core. */
  emit(event: CoreEvent): void {
    if (this.handler === null) throw new Error("nobody listens");
    this.handler(event);
  }

  /** The calls that wait, oldest first. */
  get waiting(): Call[] {
    return this.queue.map((item) => item.call);
  }

  /** Answers the oldest waiting call, which must have the name `name`. */
  answer(name: Call["name"], value: unknown): Call {
    const item = this.queue.shift();
    if (item === undefined) throw new Error(`no call waits; expected ${name}`);
    if (item.call.name !== name) throw new Error(`the call ${item.call.name} waits, not ${name}`);
    item.resolve(value);
    return item.call;
  }

  /** Rejects the oldest waiting call. */
  fail(name: Call["name"], reason: unknown): Call {
    const item = this.queue.shift();
    if (item === undefined || item.call.name !== name) throw new Error(`no call ${name} waits`);
    item.reject(reason);
    return item.call;
  }
}
