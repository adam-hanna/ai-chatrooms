import { type JSX, useCallback, useEffect, useMemo, useRef } from "react";
import type { MessageDraft } from "../../bindings/MessageDraft";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RoomState } from "../../bindings/RoomState";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { CoreError } from "../../core/errors";
import type { RoomCache } from "../../state/reducer";
import { Composer } from "../composer/Composer";
import { MembersPanel } from "../members/MembersPanel";
import { FullAutoBadge } from "../setup/FullAuto";
import { Timeline } from "../timeline/Timeline";

const ROOM_STATE_LABELS: Record<RoomState, string> = {
  running: "Running",
  paused: "Paused",
  closed: "Closed",
};

export type RoomViewProps = {
  summary: RoomSummary;
  room: RoomCache;
  providers: ProviderStatus[];
  /** The error of the last read of the missing messages, or `null`. */
  messagesError: CoreError | null;
  onSend: (draft: MessageDraft) => Promise<unknown>;
  onRetry: (memberId: string) => Promise<void>;
  /** Reads the missing messages again. */
  onReload: () => Promise<void>;
};

/**
 * One room (PRD 11): the timeline in the centre with the composer below it,
 * and the members on the right.
 */
export function RoomView(props: RoomViewProps): JSX.Element {
  const { summary, room, onSend } = props;
  const heading = useRef<HTMLHeadingElement>(null);
  const members = useMemo(() => Object.values(room.members), [room.members]);
  const hasFullAuto = members.some((member) => member.permissionPreset === "full_auto");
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
        {hasFullAuto && <FullAutoBadge />}
        {summary.brief.length > 0 && <p className="room-brief">{summary.brief}</p>}
      </header>
      <section className="room-timeline" aria-label="Timeline">
        {room.stale && props.messagesError === null && (
          <p className="notice" role="status">
            Reading the missing messages…
          </p>
        )}
        {props.messagesError !== null && (
          <div className="notice notice-error" role="alert">
            <span>Some messages could not be read: {props.messagesError.message}</span>{" "}
            <button type="button" onClick={() => void props.onReload()}>
              Read again
            </button>
          </div>
        )}
        <div className="timeline-scroll">
          <Timeline messages={room.messages} members={room.members} />
        </div>
        <div className="room-composer">
          <Composer members={members} disabled={summary.state !== "running"} onSend={send} />
        </div>
      </section>
      <aside className="room-members" aria-label="Members">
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
