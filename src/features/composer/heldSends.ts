// The sends of the composer that outlive the page of their room, on the
// phone (docs/design-phone.md, section 12; issue #632, review of PR #635,
// P2-2). The layout of the phone in `App.tsx` gives the store; the desktop
// never gives it, so there the composer works as before.
//
// After 30 s with no answer, Back works while a send still runs (the client
// sends the change again after a break, with the same request ID, and the
// computer posts it at most once). Back unmounts the composer, so the send
// moves here: one held send for each room.
//
// - A composer of the room that mounts while the send runs shows it: the
//   text, "Sending…" and Send off. So a user who comes back to the room
//   cannot post the text a second time.
// - The send ends while a composer of the room shows: that composer shows
//   the outcome, as before.
// - The send ends while no composer of the room shows: a success leaves
//   nothing. A failure gives a notice of the shell that names the room, and
//   the text comes back in the composer of the room at its next mount, with
//   the error. A send that can be in the room ("can be in the room or not")
//   gives a notice and no text.
//
// The store lives in the app: a lock unmounts the app, so a lock drops each
// held send and its text, as it drops each other draft (design 12).

import { createContext, useSyncExternalStore } from "react";

/** The outcome of a send, as the composer shows it. */
export type SendOutcome =
  | { kind: "sent" }
  | { kind: "failed"; error: string }
  /** The message can be in the room (`SENT_ANYWAY_KINDS`): the text does not come back. */
  | { kind: "maybe"; error: string };

/** The held send of one room. */
export type HeldSend = {
  /** The number of the send (`start`). */
  id: number;
  roomId: string;
  text: string;
  /** `null` while it runs. */
  outcome: SendOutcome | null;
};

export type HeldSends = {
  /** The held send of the room, or `null`. */
  get(roomId: string): HeldSend | null;
  /** A send of the composer starts; gives its number. */
  start(roomId: string, text: string): number;
  /**
   * The send `id` ended. `shown`: the composer that started it still shows
   * and shows the outcome itself.
   */
  finish(id: number, outcome: SendOutcome, shown: boolean): void;
  /** A composer of the room showed the outcome: the held send goes. */
  take(roomId: string, id: number): void;
  /** A composer of the room shows; gives the function for its unmount. */
  attach(roomId: string): () => void;
  subscribe(listener: () => void): () => void;
};

/** The store of the phone layout. `null`: the desktop. */
export const HeldSendsContext = createContext<HeldSends | null>(null);

/**
 * Makes the store. `report` gives a notice of the shell for an outcome that
 * no composer showed (a failure, or "maybe").
 */
export function createHeldSends(
  report: (roomId: string, outcome: Exclude<SendOutcome, { kind: "sent" }>) => void,
): HeldSends {
  const sends = new Map<string, HeldSend>();
  const shown = new Map<string, number>();
  const listeners = new Set<() => void>();
  let next = 0;
  const changed = (): void => {
    for (const listener of [...listeners]) listener();
  };
  return {
    get: (roomId) => sends.get(roomId) ?? null,
    start(roomId, text) {
      next += 1;
      sends.set(roomId, { id: next, roomId, text, outcome: null });
      changed();
      return next;
    },
    finish(id, outcome, byStarter) {
      const send = [...sends.values()].find((item) => item.id === id);
      if (send === undefined) return;
      if (byStarter) {
        sends.delete(send.roomId);
      } else if ((shown.get(send.roomId) ?? 0) > 0) {
        // Another composer of the room shows: it shows the outcome, then takes it.
        sends.set(send.roomId, { ...send, outcome });
      } else if (outcome.kind === "failed") {
        // The text comes back at the next mount of a composer of the room.
        sends.set(send.roomId, { ...send, outcome });
        report(send.roomId, outcome);
      } else {
        sends.delete(send.roomId);
        if (outcome.kind === "maybe") report(send.roomId, outcome);
      }
      changed();
    },
    take(roomId, id) {
      if (sends.get(roomId)?.id !== id) return;
      sends.delete(roomId);
      changed();
    },
    attach(roomId) {
      shown.set(roomId, (shown.get(roomId) ?? 0) + 1);
      return () => {
        const count = (shown.get(roomId) ?? 1) - 1;
        if (count <= 0) shown.delete(roomId);
        else shown.set(roomId, count);
      };
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

const NO_STORE = (): (() => void) => () => undefined;

/** The held send of the room, or `null` (also with no store or no room). */
export function useHeldSend(store: HeldSends | null, roomId: string | null): HeldSend | null {
  return useSyncExternalStore(store === null ? NO_STORE : store.subscribe, () =>
    store === null || roomId === null ? null : store.get(roomId),
  );
}
