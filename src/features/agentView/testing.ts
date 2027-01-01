// A fake core for the tests of the agent view. The app does not
// import this file.
//
// Each call waits until the test answers it, so that a test decides the
// order of the answers and of the events.

import type { AgentHeader } from "../../bindings/AgentHeader";
import type { RoomEventKind } from "../../bindings/RoomEventKind";
import type { RoomEventView } from "../../bindings/RoomEventView";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import type { CoreEvent } from "../../core/events";
import { member, ROOM_ID } from "../../state/testing";
import type { AgentViewApi } from "./controller";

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

export function thinkingRow(idx: number, text: string): TranscriptEvent {
  return row(idx, "thinking", { text });
}

/** #490: a tool result as a page gives it: its first 16 KiB, and the count of the bytes after them. */
export function cutResult(idx: number, id: string, output: string): TranscriptEvent {
  const cutBytes = output.length - 16_384;
  const summary = `${output.slice(0, 16_384)}\n[${cutBytes} more bytes]`;
  return { ...row(idx, "tool_result", { id, ok: true, summary }), cutBytes };
}

/** A room event of the room of the tests. */
export function roomEvent(id: number, createdAt: number, kind: RoomEventKind): RoomEventView {
  return { id, roomId: ROOM_ID, atSeq: 0, kind, createdAt };
}

export type Call =
  | { name: "getAgent"; args: [string] }
  | {
      name: "readTranscript";
      // The phone form adds the preview of a tool result (phone issue 3.2).
      args: [string, string | null, number | null] | [string, string | null, number | null, number];
    }
  | {
      name: "readTurn";
      args: [string, string, number | null] | [string, string, number | null, number];
    }
  | { name: "readTurnRow"; args: [string, string, number] };

type Waiting = { call: Call; resolve: (value: unknown) => void; reject: (reason: unknown) => void };

/** A fake core: each call waits in `waiting` until the test answers it. */
export class FakeAgentCore {
  readonly log: string[] = [];
  readonly calls: Call[] = [];
  private queue: Waiting[] = [];
  private handler: ((event: CoreEvent) => void) | null = null;
  private listened: (() => void) | null = null;
  /**
   * #459, issue 5 (d): the room events of the room. `read_room_events` does
   * not wait: it answers at once from this list, by the rules of the core
   * (`afterId`, `beforeId`, the last `limit`). Each call is in `eventReads`.
   */
  events: RoomEventView[] = [];
  readonly eventReads: [string, number | null, number | null, number | null][] = [];
  /** When set, `read_room_events` rejects with this reason. */
  eventsFailure: unknown = null;
  /** #493: the member of each `send_open_part`. It does not wait. */
  readonly openPartAsks: string[] = [];
  /** #493: runs at each `send_open_part`: a test sends the open part here. */
  onOpenPart: () => void = () => {};

  readonly api: AgentViewApi = {
    onCoreEvent: (handler) => {
      this.log.push("listen");
      this.handler = handler;
      return new Promise((resolve) => {
        this.listened = () => resolve(() => this.log.push("unlisten"));
      });
    },
    getAgent: (...args) => this.wait({ name: "getAgent", args }),
    readTranscript: (memberId, before, limit, preview) =>
      this.wait({
        name: "readTranscript",
        args:
          preview === undefined ? [memberId, before, limit] : [memberId, before, limit, preview],
      }),
    readTurn: (memberId, turnId, afterIdx, preview) =>
      this.wait({
        name: "readTurn",
        args:
          preview === undefined
            ? [memberId, turnId, afterIdx]
            : [memberId, turnId, afterIdx, preview],
      }),
    readTurnRow: (...args) => this.wait({ name: "readTurnRow", args }),
    readRoomEvents: async (roomId, afterId, beforeId, limit) => {
      this.eventReads.push([roomId, afterId, beforeId, limit]);
      if (this.eventsFailure !== null) throw this.eventsFailure;
      const sorted = [...this.events].sort((a, b) => a.id - b.id);
      const max = limit ?? 200;
      if (afterId !== null) return sorted.filter((event) => event.id > afterId).slice(0, max);
      const below = beforeId === null ? sorted : sorted.filter((event) => event.id < beforeId);
      return below.slice(Math.max(0, below.length - max));
    },
    sendOpenPart: async (memberId) => {
      this.openPartAsks.push(memberId);
      this.onOpenPart();
    },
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
