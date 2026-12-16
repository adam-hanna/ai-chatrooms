// Test doubles for the parts of `RoomView` and of the shell. The tests of the
// shell and of `RoomView` replace the real parts with these doubles
// (`vi.mock`), so that they check only the props that the parts get (design
// 8.4, docs/design-m2.md 11.5). The issues that own `Timeline`, `Composer`,
// `MembersPanel`, `RoomSettings`, `RoomActions`, `Wizard`, `TranscriptDrawer`
// and `SettingsPage` can then change them with no
// change to a test of this directory or of `src/App.test.tsx`. The app does
// not import this file.

import type { JSX } from "react";
import type { Composer } from "../composer/Composer";
import type { MembersPanel } from "../members/MembersPanel";
import type { RoomActions } from "../roomSettings/RoomActions";
import type { RoomSettings } from "../roomSettings/RoomSettings";
import type { SettingsPage } from "../settings/SettingsPage";
import type { Timeline } from "../timeline/Timeline";
import type { TranscriptDrawer } from "../transcript/TranscriptDrawer";
import type { Wizard } from "../wizard/Wizard";
import type {
  ComposerM3Props,
  MembersM3Props,
  MembersRoomProps,
  RoomCalls,
  TimelinePaging,
  TimelineRoomProps,
} from "./RoomView";

/** The props of `Timeline`, with the paging props of design 8.4 and the M2 props. */
export type TimelineProps = Parameters<typeof Timeline>[0] & TimelinePaging & TimelineRoomProps;
/** The props of `Composer`, with the M3 props. */
export type ComposerProps = Parameters<typeof Composer>[0] & ComposerM3Props;
/** The props of `MembersPanel`, with the M2 and M3 props. */
export type MembersPanelProps = Parameters<typeof MembersPanel>[0] &
  MembersRoomProps &
  MembersM3Props;
export type RoomSettingsProps = Parameters<typeof RoomSettings>[0];
export type RoomActionsProps = Parameters<typeof RoomActions>[0];
export type WizardProps = Parameters<typeof Wizard>[0];
export type TranscriptDrawerProps = Parameters<typeof TranscriptDrawer>[0];
export type SettingsPageProps = Parameters<typeof SettingsPage>[0];

/** The last props that each double got. */
export const seen: {
  timeline: TimelineProps | null;
  composer: ComposerProps | null;
  members: MembersPanelProps | null;
  roomSettings: RoomSettingsProps | null;
  roomActions: RoomActionsProps | null;
  wizard: WizardProps | null;
  transcript: TranscriptDrawerProps | null;
  settings: SettingsPageProps | null;
} = {
  timeline: null,
  composer: null,
  members: null,
  roomSettings: null,
  roomActions: null,
  wizard: null,
  transcript: null,
  settings: null,
};

export function resetSeen(): void {
  seen.timeline = null;
  seen.composer = null;
  seen.members = null;
  seen.roomSettings = null;
  seen.roomActions = null;
  seen.wizard = null;
  seen.transcript = null;
  seen.settings = null;
}

export function TranscriptDrawerDouble(props: TranscriptDrawerProps): JSX.Element {
  seen.transcript = props;
  return <div data-testid="transcript-double" />;
}

export function SettingsPageDouble(props: SettingsPageProps): JSX.Element {
  seen.settings = props;
  return <div data-testid="settings-double" />;
}

export function RoomSettingsDouble(props: RoomSettingsProps): JSX.Element {
  seen.roomSettings = props;
  return <div data-testid="room-settings-double" />;
}

export function RoomActionsDouble(props: RoomActionsProps): JSX.Element {
  seen.roomActions = props;
  return <div data-testid="room-actions-double" />;
}

export function WizardDouble(props: WizardProps): JSX.Element {
  seen.wizard = props;
  return <div data-testid="wizard-double" />;
}

/**
 * Room calls that answer at once: each action resolves and the lists are
 * empty. `inspectRepo` never answers. A test replaces the calls that it
 * checks.
 */
export function fakeRoomCalls(change: Partial<RoomCalls> = {}): RoomCalls {
  return {
    setRoomState: () => Promise.resolve(),
    updateRoom: () => Promise.resolve(),
    decide: () => Promise.resolve(),
    continueMessage: () => Promise.resolve(),
    answerClose: () => Promise.resolve(),
    addAgent: () => Promise.resolve(),
    setModerator: () => Promise.resolve(),
    removeMember: () => Promise.resolve(),
    deleteWorktree: () => Promise.resolve(),
    saveTemplate: () => Promise.resolve(),
    // No answer: a test that checks the repository gives its own call. An
    // answer after the render would change the state outside `act`.
    inspectRepo: () => new Promise<never>(() => undefined),
    // No answer, for the same reason.
    getRepoTrust: () => new Promise<never>(() => undefined),
    setRepoTrust: () => new Promise<never>(() => undefined),
    listModels: () => Promise.resolve({ models: [], fromFallback: false }),
    worktreeStatus: (memberId) =>
      Promise.resolve({
        memberId,
        path: `/work/.worktrees/${memberId}`,
        branch: memberId,
        exists: true,
        base: null,
        ahead: 0,
        dirty: false,
        unconvertedFilters: [],
      }),
    compactMember: () => Promise.resolve(),
    restartMember: () => Promise.resolve(),
    stopTurn: () => Promise.resolve(),
    startFresh: () => Promise.resolve(),
    editMember: () => Promise.resolve(),
    memberSettings: () => Promise.reject(new Error("no settings in this test")),
    listSessions: () => Promise.resolve([]),
    describeSession: () => Promise.reject(new Error("no session in this test")),
    listRules: () => Promise.resolve([]),
    revokeRule: () => Promise.resolve(),
    openTranscript: () => undefined,
    loadOlderTurns: () => Promise.resolve(),
    closeTranscript: () => undefined,
    exportRoom: () => Promise.resolve(null),
    deleteRoom: () => Promise.resolve(),
    ...change,
  };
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
