// Test helpers of the timeline: the M2 props (docs/design-m2.md, 11.5) with
// a room that runs, no room event and calls that resolve.

import type { DecisionDraft } from "../../bindings/DecisionDraft";
import type { RoomEventView } from "../../bindings/RoomEventView";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { summary } from "../../state/testing";

export type TimelineM2Props = {
  events: RoomEventView[];
  room: RoomSummary;
  onDecide: (seq: number, decision: DecisionDraft) => Promise<void>;
  onContinue: (seq: number) => Promise<void>;
  onAnswerClose: (accept: boolean) => Promise<void>;
};

const NO_EVENTS: RoomEventView[] = [];
const ROOM = summary();
const resolved = () => Promise.resolve();

/** The same objects each time, so that a render of a test does not change a prop. */
export const M2_PROPS: TimelineM2Props = {
  events: NO_EVENTS,
  room: ROOM,
  onDecide: resolved,
  onContinue: resolved,
  onAnswerClose: resolved,
};
