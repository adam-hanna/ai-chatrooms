// Test doubles for the three parts of `RoomView`. The tests of the shell and
// of `RoomView` replace the real parts with these doubles (`vi.mock`), so that
// they check only the props that `RoomView` gives (design 8.4). Issues #70 and
// #71 can then change `Timeline`, `Composer` and `MembersPanel` with no change
// to a test of this directory or of `src/App.test.tsx`. The app does not
// import this file.

import type { JSX } from "react";
import type { Composer } from "../composer/Composer";
import type { MembersPanel } from "../members/MembersPanel";
import type { Timeline } from "../timeline/Timeline";
import type { TimelinePaging } from "./RoomView";

/** The props of `Timeline`, with the optional paging props of design 8.4. */
export type TimelineProps = Parameters<typeof Timeline>[0] & TimelinePaging;
export type ComposerProps = Parameters<typeof Composer>[0];
export type MembersPanelProps = Parameters<typeof MembersPanel>[0];

/** The last props that each double got. */
export const seen: {
  timeline: TimelineProps | null;
  composer: ComposerProps | null;
  members: MembersPanelProps | null;
} = { timeline: null, composer: null, members: null };

export function resetSeen(): void {
  seen.timeline = null;
  seen.composer = null;
  seen.members = null;
}

export function TimelineDouble(props: TimelineProps): JSX.Element {
  seen.timeline = props;
  return <div data-testid="timeline-double" />;
}

export function ComposerDouble(props: ComposerProps): JSX.Element {
  seen.composer = props;
  return <div data-testid="composer-double" />;
}

export function MembersPanelDouble(props: MembersPanelProps): JSX.Element {
  seen.members = props;
  return <div data-testid="members-double" />;
}

/** The seqs that the timeline double got last. */
export function timelineSeqs(): number[] {
  return seen.timeline?.messages.map((message) => message.seq) ?? [];
}
