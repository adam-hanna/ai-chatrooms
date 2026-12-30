// The signal of each part of `data://changed` for the parts that a component
// reads itself (docs/design-phone.md, sections 11.1 and 11.2; phone issue
// 1.3): the trust of a repository, the "Always allow" rules of an agent and
// the worktrees. The controller reads the other parts into the state.
//
// The signal holds no value of the core: only a count for each part. A
// component that shows a part reads it again when the count of its part
// changes, so only a component that shows reads. The controller adds 1 to a
// part at its `data://changed`, and to each part at `core://resync`.

import { useSyncExternalStore } from "react";
import type { DataPart } from "../bindings/DataPart";

/** Each part of `DataPart`. A new part in Rust fails the type check here. */
const PARTS: Record<DataPart, true> = {
  agent_defaults: true,
  room_defaults: true,
  notifications: true,
  providers: true,
  repo_trust: true,
  approval_rules: true,
  templates: true,
  worktrees: true,
};

/** Each part of `DataPart`, in the order of the binding. */
export const DATA_PARTS = Object.keys(PARTS) as DataPart[];

const counts = new Map<DataPart, number>();
const listeners = new Set<() => void>();

/** Adds 1 to the count of each part of `parts`, and tells each listener. */
export function signalData(parts: readonly DataPart[]): void {
  for (const part of parts) {
    counts.set(part, (counts.get(part) ?? 0) + 1);
  }
  for (const listener of listeners) {
    listener();
  }
}

/** The count of a part: it changes at each change of the part that another screen or this one made. */
export function dataRevision(part: DataPart): number {
  return counts.get(part) ?? 0;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * The count of a part, for a component. Put it in the dependencies of the
 * effect that reads the part: the effect then reads again at each change.
 */
export function useDataRevision(part: DataPart): number {
  return useSyncExternalStore(
    subscribe,
    () => dataRevision(part),
    () => dataRevision(part),
  );
}
