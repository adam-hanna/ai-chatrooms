import type { JSX } from "react";
import { FULL_AUTO_WARNING } from "../setup/FullAuto";
import type { PresetWarning } from "./presetWarning";

/** The text that a screen reader reads for the Full auto badge. */
export const FULL_AUTO_NAME = "Full auto: this agent runs commands without asking";

/** The text that a screen reader reads for the badge of an unknown preset. */
export const UNKNOWN_PRESET_NAME =
  "Safety unknown: the app does not know the permission preset of this agent";

/** The warning of an unknown preset, as full sentences. */
export const UNKNOWN_PRESET_WARNING =
  "The app does not know the permission preset of this agent. Treat it as Full auto: it can run any command without asking.";

/** The note of the members panel when an agent has an unknown preset. */
export const UNKNOWN_PRESET_NOTE =
  "The app does not know the permission preset of an agent. Treat that agent as Full auto: it can run any command without asking.";

const BADGES = {
  full_auto: { text: "Full auto", name: FULL_AUTO_NAME, title: FULL_AUTO_WARNING },
  unknown: { text: "Safety unknown", name: UNKNOWN_PRESET_NAME, title: UNKNOWN_PRESET_WARNING },
} satisfies Record<NonNullable<PresetWarning>, { text: string; name: string; title: string }>;

/**
 * The safety badge of a member (PRD 6.4, PRD 12 "Full auto is visible"). It
 * does not depend on hover or on colour: it has an icon, a visible text, and a
 * text for a screen reader that says what it means. The title gives the full
 * warning on hover. Both warnings have the same look: "Safety unknown" is as
 * prominent as "Full auto". Get the warning from `presetWarning`.
 */
export function PresetWarningBadge(props: { warning: NonNullable<PresetWarning> }): JSX.Element {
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
      <span className="members-sr-only">{badge.name}</span>
    </span>
  );
}
