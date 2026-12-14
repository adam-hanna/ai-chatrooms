// Values for the tests of the members panel. The app does not import this file.

import { summary } from "../../state/testing";
import type { MembersPanel } from "./MembersPanel";

/** The props of `MembersPanel`. */
export type PanelProps = Parameters<typeof MembersPanel>[0];

/** The M2 props of `MembersPanel` (docs/design-m2.md, 11.5). */
export type PanelRoomProps = Omit<PanelProps, "members" | "providers" | "activity" | "onRetry">;

/**
 * M2 props that answer at once and never change: the same object and the
 * same functions at each render, so that `memo` of the cards works. A test
 * that checks a call gives its own props.
 */
export const ROOM_PROPS: PanelRoomProps = {
  room: summary(),
  repo: null,
  listModels: () => Promise.resolve({ models: [], fromFallback: false }),
  // No answer: a test that checks a worktree gives its own call. An answer
  // after the render would change the state outside `act`.
  worktreeStatus: () => new Promise<never>(() => undefined),
  onAddAgent: () => Promise.resolve(),
  onRemove: () => Promise.resolve(),
  onDeleteWorktree: () => Promise.resolve(),
  onSaveTemplate: () => Promise.resolve(),
  templateNames: [],
};
