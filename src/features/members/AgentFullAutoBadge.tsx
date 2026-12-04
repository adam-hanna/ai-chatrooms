import type { JSX } from "react";
import { FULL_AUTO_WARNING } from "../setup/FullAuto";

/** The text that a screen reader reads for the badge. */
export const FULL_AUTO_NAME = "Full auto: this agent runs commands without asking";

/**
 * The Full auto badge of an agent card (PRD 6.4, PRD 12 "Full auto is
 * visible"). It is a safety signal, so it does not depend on hover or on
 * colour: it has an icon, the visible text "Full auto", and a text for a
 * screen reader that says what the preset means. The title gives the full
 * warning on hover. The members panel also shows the full warning as text.
 */
export function AgentFullAutoBadge(): JSX.Element {
  return (
    <span className="badge badge-warning member-full-auto" title={FULL_AUTO_WARNING}>
      <svg
        className="member-full-auto-icon"
        viewBox="0 0 16 16"
        width="12"
        height="12"
        aria-hidden="true"
        focusable="false"
      >
        <path d="M8 1.5 15 14H1L8 1.5Z" fill="none" stroke="currentColor" strokeWidth="1.6" />
        <path d="M8 6v4" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
        <circle cx="8" cy="12" r="0.9" fill="currentColor" />
      </svg>
      <span aria-hidden="true">Full auto</span>
      <span className="members-sr-only">{FULL_AUTO_NAME}</span>
    </span>
  );
}
