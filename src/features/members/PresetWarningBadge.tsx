import type { JSX } from "react";
import type { PresetWarning } from "./presetWarning";
import "./PresetWarningBadge.css";

// The one safety badge of the app (PRD 6.4, PRD 12 "Full auto is visible"),
// and its texts. The kind `room` is the badge of the room switch "Full auto
// for every agent" (#500) in the room header and in the list of rooms. The room header, the member cards, the note of the members
// panel and the setup form all use them. `presetWarning` decides which badge
// a member gets.

/** The full warning of the preset Full auto. M1 runs each agent on Full auto (PRD 13). */
export const FULL_AUTO_WARNING =
  "Nothing asks before an edit or a command. The safety checks of the CLI are off, and no sandbox limits the agent. Nothing stops a write outside the repository path.";

/** The text that a screen reader reads for the Full auto badge. */
export const FULL_AUTO_NAME = "Full auto: this agent runs commands without asking";

/** The text that a screen reader reads for the badge of an unknown preset. */
export const UNKNOWN_PRESET_NAME =
  "Safety unknown: the app does not know the permission preset of this agent";

/** The full warning of an unknown preset. */
export const UNKNOWN_PRESET_WARNING =
  "The app does not know the permission preset of this agent. Treat it as Full auto: it can run any command without asking.";

/** The note of the members panel when an agent has an unknown preset. */
export const UNKNOWN_PRESET_NOTE =
  "The app does not know the permission preset of an agent. Treat that agent as Full auto: it can run any command without asking.";

/** The text that a screen reader reads for the badge of the room switch (#500). */
export const ROOM_FULL_AUTO_NAME =
  "Full auto for every agent: each agent of this room runs commands without asking";

/** The full warning of the room switch (#500). */
export const ROOM_FULL_AUTO_WARNING = `Each agent of this room runs on Full auto, also an agent that you add. The moderator stays on Ask. ${FULL_AUTO_WARNING}`;

/** The badges: the warning of a member, and `room` for the room switch (#500). */
export type BadgeKind = NonNullable<PresetWarning> | "room";

const BADGES = {
  full_auto: { text: "Full auto", name: FULL_AUTO_NAME, title: FULL_AUTO_WARNING },
  unknown: { text: "Safety unknown", name: UNKNOWN_PRESET_NAME, title: UNKNOWN_PRESET_WARNING },
  room: { text: "Full auto", name: ROOM_FULL_AUTO_NAME, title: ROOM_FULL_AUTO_WARNING },
} satisfies Record<BadgeKind, { text: string; name: string; title: string }>;

/**
 * The safety badge. It does not depend on hover or on colour: it has a warning
 * icon, a visible text, and a text for a screen reader that says what it
 * means. The title gives the full warning on hover. Both warnings have the
 * same look: "Safety unknown" is as prominent as "Full auto". It does not
 * shrink, so a long text next to it cannot hide it.
 *
 * The component imports its own CSS, and the CSS does not depend on the
 * order of the stylesheets, so the badge has the same layout in each place.
 */
export function PresetWarningBadge(props: { warning: BadgeKind }): JSX.Element {
  const badge = BADGES[props.warning];
  return (
    <span
      className={`badge badge-warning member-warning member-warning-${props.warning}`}
      title={badge.title}
    >
      <svg
        className="member-warning-icon"
        viewBox="0 0 16 16"
        width="12"
        height="12"
        aria-hidden="true"
        focusable="false"
      >
        <path
          className="member-warning-triangle"
          d="M8 1.5 15 14H1L8 1.5Z"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.6"
        />
        <path d="M8 6v4" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
        <circle cx="8" cy="12" r="0.9" fill="currentColor" />
      </svg>
      <span aria-hidden="true">{badge.text}</span>
      <span className="member-warning-name">{badge.name}</span>
    </span>
  );
}
