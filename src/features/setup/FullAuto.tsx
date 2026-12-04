import type { JSX } from "react";
import { FULL_AUTO_WARNING, PresetWarningBadge } from "../members/PresetWarningBadge";

/**
 * The Full auto badge of the setup form. It is the one safety badge of the app
 * (`PresetWarningBadge`), with the warning `full_auto`: each agent of the form
 * runs on Full auto in M1.
 */
export function FullAutoBadge(): JSX.Element {
  return <PresetWarningBadge warning="full_auto" />;
}

/**
 * The warning of the setup form: each agent of M1 runs on Full auto (PRD 6.4,
 * PRD 12 "Full auto is visible", PRD 13). The text is `FULL_AUTO_WARNING` of
 * the one safety badge.
 */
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
