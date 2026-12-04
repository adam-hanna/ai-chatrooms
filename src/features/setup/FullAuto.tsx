import type { JSX } from "react";

/**
 * The warning text of the preset Full auto (PRD 6.4, PRD 12 "Full auto is
 * visible"). M1 has no approvals tray, so each agent runs on Full auto (PRD 13).
 */
export const FULL_AUTO_WARNING =
  "Nothing asks before an edit or a command. The safety checks of the CLI are off, and no sandbox limits the agent. Nothing stops a write outside the repository path.";

/** The accessible name of the badge: what the preset means, not only its name. */
export const FULL_AUTO_NAME = "Full auto: the safety checks of the CLI are off";

/**
 * The warning badge of an agent on Full auto. In M1 each agent runs with its
 * safety checks off, so this badge is the main safety signal. It does not
 * depend on hover or on colour: it has a warning icon and the visible text
 * "Full auto", and its accessible name says what the preset means. The title
 * gives the full warning on hover. It does not shrink or wrap, so long text
 * next to it cannot hide it.
 *
 * The member cards of PR #120 have their own badge (`AgentFullAutoBadge`).
 * When both are in `develop`, one change can merge the two.
 */
export function FullAutoBadge(): JSX.Element {
  return (
    <span
      className="badge badge-warning badge-full-auto"
      role="img"
      aria-label={FULL_AUTO_NAME}
      title={FULL_AUTO_WARNING}
    >
      <svg
        className="badge-full-auto-icon"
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
      Full auto
    </span>
  );
}

/** The warning of the setup form: each agent of M1 runs on Full auto. */
export function FullAutoWarning(): JSX.Element {
  return (
    <aside className="warning" aria-label="Full auto warning">
      <p>
        <FullAutoBadge /> <strong>Each agent runs on Full auto in this version.</strong>
      </p>
      <p>{FULL_AUTO_WARNING}</p>
    </aside>
  );
}
