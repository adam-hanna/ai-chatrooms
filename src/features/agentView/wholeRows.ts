// The whole tool results of the history of one agent (#490;
// docs/design-agent-view.md, section 4.6).
//
// A page of the core has only the first 16 KiB of a longer tool result. The
// owner wants each text in full, with no click. So the view reads the whole row
// (`read_turn_row`) by itself when the row is near the visible area, and shows
// it open.
//
// - The history asks for the rows near the visible area at each move, the
//   nearest one first (`want`). At most `MAX_LOADS` reads run at the same time.
//   A row that waited and is not near any more is not read.
// - A read that failed waits for "Try again" (`retry`).
// - The view keeps a whole result only while its row is in the page (`retain`).
// - An answer after `stop` (another agent, another room), or for a row that
//   left the page, does nothing.
// - The phone form (docs/design-phone.md, section 6.5) reads no row by
//   itself: a tap on "Show all" reads one (`request`).
//
// No React and no DOM.

import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { resultOf, type ToolResult } from "./turnRows";

/** The most reads at the same time. */
export const MAX_LOADS = 4;

/** The row to read. */
export type RowId = { turnId: string; idx: number };

export type WholeResult =
  | { state: "loading" }
  | { state: "failed"; error: string }
  | { state: "ready"; result: ToolResult };

export type WholeRows = {
  /** Starts, and returns the function that stops. */
  start(): () => void;
  /** The rows near the visible area, the nearest one first. They replace the rows that wait. */
  want(rows: readonly RowId[]): void;
  /** Reads a row again after a failure, before the rows that wait. */
  retry(row: RowId): void;
  /** Reads a row now, at a tap (the phone). A row that is read or loads does not change. */
  request(row: RowId): void;
  /** Forgets each result whose row is not in the page. */
  retain(inPage: (row: RowId) => boolean): void;
  /** `undefined`: no read of the row started. */
  get(row: RowId): WholeResult | undefined;
  /** Calls `listener` at each change of one row. */
  subscribe(row: RowId, listener: () => void): () => void;
  /** Calls `listener` at each change of any row, before the listeners of the row. */
  subscribeAll(listener: () => void): () => void;
  /** The count of the changes. */
  version(): number;
};

export function rowIdText(row: RowId): string {
  return `${row.turnId}/${row.idx}`;
}

export function createWholeRows(
  read: (row: RowId) => Promise<TranscriptEvent>,
  errorLimit: (text: string) => string = (text) => text,
): WholeRows {
  const results = new Map<string, { row: RowId; value: WholeResult }>();
  const listeners = new Map<string, Set<() => void>>();
  const allListeners = new Set<() => void>();
  let version = 0;
  let waiting: readonly RowId[] = [];
  let loads = 0;
  let active = false;

  function set(row: RowId, value: WholeResult): void {
    const key = rowIdText(row);
    results.set(key, { row, value });
    version += 1;
    for (const listener of allListeners) listener();
    for (const listener of listeners.get(key) ?? []) listener();
  }

  function load(row: RowId): void {
    const loading: WholeResult = { state: "loading" };
    loads += 1;
    set(row, loading);
    /** The row left the page, or the view stopped: nobody waits for the answer. */
    const isLate = () => results.get(rowIdText(row))?.value !== loading;
    read(row)
      .then((event) => {
        if (isLate()) return;
        const result = resultOf(event);
        if (result === null) throw new Error("the row is not a tool result");
        set(row, { state: "ready", result });
      })
      .catch((reason: unknown) => {
        if (isLate()) return;
        set(row, { state: "failed", error: errorLimit(errorText(toCoreError(reason))) });
      })
      .finally(() => {
        loads -= 1;
        pump();
      });
  }

  function pump(): void {
    if (!active) return;
    for (const row of waiting) {
      if (loads >= MAX_LOADS) return;
      if (!results.has(rowIdText(row))) load(row);
    }
  }

  return {
    start() {
      active = true;
      return () => {
        active = false;
        waiting = [];
        results.clear();
      };
    },
    want(rows) {
      waiting = rows;
      pump();
    },
    retry(row) {
      if (!active || results.get(rowIdText(row))?.value.state !== "failed") return;
      results.delete(rowIdText(row));
      load(row);
    },
    request(row) {
      if (!active || results.has(rowIdText(row))) return;
      load(row);
    },
    retain(inPage) {
      waiting = waiting.filter(inPage);
      for (const [key, { row }] of results) if (!inPage(row)) results.delete(key);
    },
    subscribeAll(listener) {
      allListeners.add(listener);
      return () => allListeners.delete(listener);
    },
    version: () => version,
    get: (row) => results.get(rowIdText(row))?.value,
    subscribe(row, listener) {
      const key = rowIdText(row);
      const set = listeners.get(key) ?? new Set();
      set.add(listener);
      listeners.set(key, set);
      return () => {
        set.delete(listener);
        if (set.size === 0 && listeners.get(key) === set) listeners.delete(key);
      };
    },
  };
}
