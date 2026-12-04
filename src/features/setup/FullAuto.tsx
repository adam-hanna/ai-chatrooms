import type { JSX } from "react";

/**
 * The warning text of the preset Full auto (PRD 6.4, PRD 12 "Full auto is
 * visible"). M1 has no approvals tray, so each agent runs on Full auto (PRD 13).
 */
export const FULL_AUTO_WARNING =
  "Nothing asks before an edit or a command. The safety checks of the CLI are off, and no sandbox limits the agent. Nothing stops a write outside the repository path.";

/** The warning badge of an agent on Full auto. */
export function FullAutoBadge(): JSX.Element {
  return (
    <span className="badge badge-warning" title={FULL_AUTO_WARNING}>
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
