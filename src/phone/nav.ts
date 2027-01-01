// The back stack of the phone form (docs/design-phone.md, section 14.1).
//
// The back gesture of Android closes the top dialog, then the room, then the
// app. Each page and each dialog over the list of rooms is one layer of this
// stack. A layer comes with a close function, and the stack holds them in
// the order of their open.
//
// The webview gets the back gesture as a step back in the history of the
// page. So the stack keeps one history entry for each layer: a push adds an
// entry, and a step back (`popstate`) closes the top layer. A layer that the
// UI closes itself (Cancel, the Back button of a page) removes one entry, and
// the stack ignores the `popstate` of that removal. With no layer the stack
// has no entry, so the back gesture goes to the OS, and the app closes.
//
// The entries are all the same: only their count matters. So a removal takes
// away the last entry, also when the layer is not the top one.
//
// A reload of the page keeps the entries of the page before (phone issue
// 4.1). With no layer, a back gesture on such an entry steps back again, up
// to the first entry of the page: no gesture is lost on an entry that closes
// nothing, and the screen never goes empty.
//
// The desktop build never imports this file (`src/phone/modules.ts`). The
// app reads the stack through `BackLayersContext` of
// `src/features/roomSettings/Modal.tsx`, and `src/phone/boot.tsx` gives it.

import type { BackLayers } from "../features/roomSettings/Modal";

/**
 * The part of `History` that the stack uses. `state` tells an entry of the
 * stack from the first entry of the page (phone issue 4.1).
 */
export type HistoryLike = Pick<History, "pushState" | "go"> & { readonly state?: unknown };

/** The part of `Window` that the stack uses. */
export type PopTarget = Pick<Window, "addEventListener" | "removeEventListener">;

export type BackStack = BackLayers & {
  /** Closes the top layer, as the back gesture does. `false`: no layer. */
  back(): boolean;
  /** The count of the open layers. */
  depth(): number;
  /** Listens to the back gesture. Returns the function that stops. */
  start(): () => void;
};

type Layer = { close: () => boolean | undefined };

/** The state of each history entry of the stack. */
const ENTRY = { aichatroomsBack: true };

/** True for the state of an entry of the stack (also one of a page before a reload). */
function isEntry(state: unknown): boolean {
  return (
    typeof state === "object" &&
    state !== null &&
    (state as { aichatroomsBack?: unknown }).aichatroomsBack === true
  );
}

/**
 * A back stack. With `history` and `target` it keeps the history entries of
 * the page (the phone build). With `null` it keeps only the layers (tests).
 */
export function createBackStack(
  env: { history: HistoryLike; target: PopTarget } | null,
): BackStack {
  const layers: Layer[] = [];
  /** The history entries that the UI removed, and that wait for one `go`. */
  let owed = 0;
  /** The `popstate` events that come from a `go` of the stack itself. */
  let skip = 0;

  function addEntry(): void {
    env?.history.pushState(ENTRY, "");
  }

  /** Removes one entry. Many removals in one task give one `go`, thus one `popstate`. */
  function removeEntry(): void {
    if (env === null) return;
    owed += 1;
    if (owed > 1) return;
    queueMicrotask(() => {
      const count = owed;
      owed = 0;
      if (count === 0) return;
      skip += 1;
      env.history.go(-count);
    });
  }

  /** Closes the top layer. A layer whose close gives `false` stays (a dialog that is busy). */
  function closeTop(): boolean {
    const top = layers.pop();
    if (top === undefined) return false;
    if (top.close() === false) {
      layers.push(top);
      return true;
    }
    return true;
  }

  function onPop(): void {
    if (skip > 0) {
      skip -= 1;
      return;
    }
    // Phone issue 4.1: a reload of the page (after "Start again on this
    // phone", or by the OS) keeps the history entries of the page before,
    // and the new stack has no layer for them. A back gesture on such an
    // entry goes on back to the first entry of the page, so that the user
    // is never stuck on an entry that closes nothing.
    if (layers.length === 0) {
      if (isEntry(env?.history.state)) env?.history.go(-1);
      return;
    }
    const before = layers.length;
    closeTop();
    // The layer stayed: it needs its entry again.
    if (layers.length === before && before > 0) addEntry();
  }

  return {
    push(close) {
      const layer: Layer = { close };
      layers.push(layer);
      addEntry();
      return () => {
        const index = layers.indexOf(layer);
        // The back gesture closed it: its entry is gone already.
        if (index === -1) return;
        layers.splice(index, 1);
        removeEntry();
      };
    },
    back() {
      const before = layers.length;
      if (!closeTop()) return false;
      if (layers.length < before) removeEntry();
      return true;
    },
    depth: () => layers.length,
    start() {
      if (env === null) return () => undefined;
      env.target.addEventListener("popstate", onPop);
      return () => env.target.removeEventListener("popstate", onPop);
    },
  };
}
