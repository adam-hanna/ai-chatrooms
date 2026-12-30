// The rooms sidebar (PRD 11.1; docs/design-m2.md, sections 11.4 and 11.5).

import { type JSX, useMemo } from "react";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { platform } from "../../core/platform";
import {
  FULL_AUTO_ENDING_TEXT,
  FULL_AUTO_ENDING_WARNING,
  ROOM_FULL_AUTO_WARNING,
} from "../members/PresetWarningBadge";
import { roomStateLabel, unreadCount } from "../room/roomText";
import "./sidebar.css";
import "./sidebar.phone.css";

export type SidebarProps = {
  rooms: RoomSummary[];
  activeRoomId: string | null;
  onSelect: (roomId: string) => void;
  onNewRoom: () => void;
  onTemplates: () => void;
};

/** The order of the rows: the order of creation. The ID breaks a tie, so the order is stable. */
export function byCreation(a: RoomSummary, b: RoomSummary): number {
  if (a.createdAt !== b.createdAt) {
    return a.createdAt - b.createdAt;
  }
  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

/**
 * One row for each room, in the order of creation: the name, the state
 * (Running, Paused, Quiet, Closed; not Quiet while a message waits for a
 * decision), the unread count (`lastSeq - readSeq`; none on the row of the
 * room that shows), a badge with the count of messages that wait for the
 * human (`needsRouting`, the messages in `needs_human`, design-m5 15.5),
 * the badge "No moderator" (a room of an earlier version), the badge "Full
 * auto" next to the name when the room switch "Full auto for every agent" is
 * on (#500), "Full auto until this turn ends" while the process of an agent
 * still has Full auto after a change (`fullAutoEnding`), and a badge with
 * the count of agents that wait for an approval (`needsApproval`,
 * docs/design-m3.md 13.4). The buttons New room and Templates open the
 * wizard.
 *
 * The phone form (docs/design-phone.md, section 14; phone issue 3.2): the
 * list is the first page. A phone has no hover, so the count of agents that
 * wait for an approval shows its words, not only a number in a title. A tap
 * on a row opens the room, where the tap form of "Full auto" is.
 */
export function Sidebar(props: SidebarProps): JSX.Element {
  const rooms = useMemo(() => [...props.rooms].sort(byCreation), [props.rooms]);
  return (
    <nav className="sidebar" aria-label="Rooms">
      <div className="sidebar-actions">
        <button type="button" onClick={props.onNewRoom}>
          New room
        </button>
        <button type="button" onClick={props.onTemplates}>
          Templates
        </button>
      </div>
      {rooms.length === 0 ? (
        <p className="muted sidebar-empty">No rooms yet.</p>
      ) : (
        <ul className="sidebar-rooms">
          {rooms.map((room) => (
            <li key={room.id}>
              <RoomRow
                room={room}
                active={room.id === props.activeRoomId}
                onSelect={props.onSelect}
              />
            </li>
          ))}
        </ul>
      )}
    </nav>
  );
}

function RoomRow(props: {
  room: RoomSummary;
  active: boolean;
  onSelect: (roomId: string) => void;
}): JSX.Element {
  const { room } = props;
  const state = roomStateLabel(room);
  // The room that shows is marked read within a second (docs/design-m2.md,
  // 11.3), so its row shows no count: it would come and go at each message.
  const unread = props.active ? 0 : unreadCount(room);
  return (
    <button
      type="button"
      className={`sidebar-room${props.active ? " sidebar-room-active" : ""}`}
      aria-current={props.active ? "page" : undefined}
      onClick={() => props.onSelect(room.id)}
    >
      <span className="sidebar-room-head">
        <span className="sidebar-room-name">{room.name}</span>
        {/* #500: the words, not only a colour. */}
        {room.fullAuto && (
          <span
            className="badge badge-warning sidebar-full-auto"
            data-testid="full-auto"
            title={ROOM_FULL_AUTO_WARNING}
          >
            <span className="sidebar-sr-only">, </span>
            Full auto
            <span className="sidebar-sr-only"> for every agent</span>
          </span>
        )}
        {/* #500: off, but a process still runs on Full auto until its turn ends. */}
        {!room.fullAuto && room.fullAutoEnding && (
          <span
            className="badge badge-warning sidebar-full-auto"
            data-testid="full-auto-ending"
            title={FULL_AUTO_ENDING_WARNING}
          >
            <span className="sidebar-sr-only">, </span>
            {FULL_AUTO_ENDING_TEXT}
          </span>
        )}
      </span>
      <span className="sidebar-room-facts">
        <span className={`sidebar-room-state sidebar-room-state-${state.toLowerCase()}`}>
          <span className="sidebar-sr-only">, </span>
          {state}
        </span>
        {unread > 0 && (
          <span className="badge sidebar-unread" data-testid="unread">
            <span className="sidebar-sr-only">, </span>
            {unread}
            <span className="sidebar-sr-only"> unread</span>
          </span>
        )}
        {room.needsRouting > 0 && (
          <span className="badge badge-warning sidebar-needs-routing" data-testid="needs-routing">
            <span className="sidebar-sr-only">, </span>
            {room.needsRouting}
            <span className="sidebar-sr-only"> wait for your decision</span>
          </span>
        )}
        {!room.hasModerator && (
          <span className="badge badge-warning sidebar-no-moderator" data-testid="no-moderator">
            <span className="sidebar-sr-only">, </span>
            No moderator
          </span>
        )}
        {room.needsApproval > 0 && platform.form === "phone" && (
          <span className="badge badge-warning sidebar-needs-approval" data-testid="needs-approval">
            <span className="sidebar-sr-only">, </span>
            {needApprovalText(room.needsApproval)}
          </span>
        )}
        {room.needsApproval > 0 && platform.form !== "phone" && (
          <span
            className="badge badge-warning sidebar-needs-approval"
            data-testid="needs-approval"
            title="Agents that wait for an approval"
          >
            <span className="sidebar-sr-only">, </span>
            {room.needsApproval}
            <span className="sidebar-sr-only">
              {room.needsApproval === 1 ? " agent needs approval" : " agents need approval"}
            </span>
          </span>
        )}
      </span>
    </button>
  );
}

/** The count of agents that wait for an approval, in words. */
export function needApprovalText(count: number): string {
  return count === 1 ? "1 agent needs approval" : `${count} agents need approval`;
}
