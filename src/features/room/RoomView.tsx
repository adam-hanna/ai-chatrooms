import { type JSX, useCallback, useEffect, useMemo, useRef } from "react";
import type { MessageDraft } from "../../bindings/MessageDraft";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RoomState } from "../../bindings/RoomState";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { errorText } from "../../core/coreText";
import type { CoreError } from "../../core/errors";
import { isRemoved } from "../../state/members";
import type { RoomCache } from "../../state/reducer";
import { Composer } from "../composer/Composer";
import { MembersPanel } from "../members/MembersPanel";
import { PresetWarningBadge } from "../members/PresetWarningBadge";
import { roomWarnings } from "../members/presetWarning";
import { Timeline } from "../timeline/Timeline";

const ROOM_STATE_LABELS: Record<RoomState, string> = {
  running: "Running",
  paused: "Paused",
  closed: "Closed",
};

/**
 * The paging props of `Timeline` (design 8.4). They are optional: a
 * `Timeline` that does not read them ignores them.
 */
export type TimelinePaging = {
  /** Reads the page before the oldest message. Rejects with a `CoreError`. */
  onLoadOlder?: () => Promise<void>;
  /** `true` when the core has messages older than the first one in `messages`. */
  hasOlder?: boolean;
};

export type RoomViewProps = {
  summary: RoomSummary;
  room: RoomCache;
  providers: ProviderStatus[];
  /** The error of the last read of the missing messages, or `null`. */
  messagesError: CoreError | null;
  /** The error of the last read of the providers, or `null`. */
  providersError: CoreError | null;
  /**
   * The error of a read of the room or of the list of rooms while the room
   * shows (a resync), or `null`. Some changes can then be missing.
   */
  roomError: CoreError | null;
  /** Reads the page before the oldest cached message. */
  onLoadOlder: () => Promise<void>;
  onSend: (draft: MessageDraft) => Promise<unknown>;
  onRetry: (memberId: string) => Promise<void>;
  /** Does each failed read again. */
  onReload: () => Promise<void>;
};

/**
 * One room (PRD 11): the timeline in the centre with the composer below it,
 * and the members on the right.
 *
 * The seams of `Timeline`, `Composer` and `MembersPanel` (design 8.4). This
 * component owns the layout, and each part fills its slot:
 *
 * - Timeline slot: a flex column box with a fixed height that does not
 *   scroll. The root element of `Timeline` fills it (`flex: 1 1 auto;
 *   min-height: 0`) and owns its scrolling (`overflow-y: auto`), for example
 *   with a ref to that root element.
 * - Composer slot: below the timeline, with the height of its content. It
 *   does not scroll.
 * - Members slot: a box with a fixed height that scrolls (`overflow-y: auto`).
 *   `MembersPanel` needs no scroll code.
 *
 * `Composer` gets the members that are not removed. `MembersPanel` gets each
 * member, also a removed one: it must not show a removed member as active
 * (`isRemoved` in `src/state/members.ts`).
 *
 * The props of the three parts are their whole contract. No part reads a
 * class name or an element of this file.
 */
export function RoomView(props: RoomViewProps): JSX.Element {
  const { summary, room, onSend } = props;
  const heading = useRef<HTMLHeadingElement>(null);
  // Each member, also a removed one, for the members panel (it shows a
  // removed member as removed). The composer gets only the members that can
  // get a message.
  const members = useMemo(() => Object.values(room.members), [room.members]);
  const activeMembers = useMemo(() => members.filter((member) => !isRemoved(member)), [members]);
  // The safety badges of the room. The rule fails closed: an agent with no
  // preset or an unknown preset shows "Safety unknown" (`roomWarnings`, the
  // same rule as the member cards).
  const warnings = useMemo(() => roomWarnings(members), [members]);
  // The first `seq` is 1 and the log has no gap, so a first cached `seq`
  // above 1 means that older messages exist.
  const paging: TimelinePaging = {
    onLoadOlder: props.onLoadOlder,
    hasOlder: (room.messages[0]?.seq ?? 1) > 1,
  };
  const send = useCallback(
    async (draft: MessageDraft) => {
      await onSend(draft);
    },
    [onSend],
  );

  // The room replaces the setup form. Move the focus to its heading.
  useEffect(() => {
    heading.current?.focus();
  }, []);

  return (
    <div className="room">
      <header className="room-header">
        <h1 ref={heading} tabIndex={-1}>
          {summary.name}
        </h1>
        <span className={`badge room-state room-state-${summary.state}`}>
          {ROOM_STATE_LABELS[summary.state]}
        </span>
        {warnings.map((warning) => (
          <PresetWarningBadge key={warning} warning={warning} />
        ))}
        {summary.brief.length > 0 && (
          // A long brief scrolls in a box of some lines, so that it cannot
          // take the height of the timeline. The box takes the focus, so that
          // the keyboard can scroll it (WCAG 2.1.1).
          // biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus.
          <section className="room-brief" aria-label="Brief" tabIndex={0}>
            {summary.brief}
          </section>
        )}
      </header>
      <section className="room-timeline" aria-label="Timeline">
        {props.roomError !== null && (
          <div className="notice notice-error" role="alert">
            <span>
              The room could not be read again, so some changes can be missing:{" "}
              {errorText(props.roomError)}
            </span>{" "}
            <button type="button" onClick={() => void props.onReload()}>
              Read again
            </button>
          </div>
        )}
        {room.stale && props.messagesError === null && (
          <p className="notice" role="status">
            Reading the missing messages…
          </p>
        )}
        {props.messagesError !== null && (
          <div className="notice notice-error" role="alert">
            <span>Some messages could not be read: {errorText(props.messagesError)}</span>{" "}
            <button type="button" onClick={() => void props.onReload()}>
              Read again
            </button>
          </div>
        )}
        <div className="room-timeline-slot">
          <Timeline messages={room.messages} members={room.members} {...paging} />
        </div>
        <div className="room-composer">
          <Composer members={activeMembers} disabled={summary.state !== "running"} onSend={send} />
        </div>
      </section>
      <aside className="room-members" aria-label="Members">
        {props.providersError !== null && (
          <div className="notice notice-error" role="alert">
            <span>The providers could not be read: {errorText(props.providersError)}</span>{" "}
            <button type="button" onClick={() => void props.onReload()}>
              Try again
            </button>
          </div>
        )}
        <MembersPanel
          members={members}
          providers={props.providers}
          activity={room.activity}
          onRetry={props.onRetry}
        />
      </aside>
    </div>
  );
}
