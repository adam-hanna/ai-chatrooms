// The settings page: the defaults of a new agent (PRD 11.8; docs/design-m3.md,
// section 13.5). Wave 0 (#270) gives the props. Issue #283 builds the page.

import type { JSX } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";

export type SettingsPageProps = {
  defaults: AgentDefaults;
  /** Rejects with a `CoreError`. */
  onSave: (defaults: AgentDefaults) => Promise<void>;
  onClose: () => void;
};

/** The stub of wave 0: a Close button only. */
export function SettingsPage(props: SettingsPageProps): JSX.Element {
  return (
    <section className="settings-page" aria-label="Settings">
      <p>The settings page is not built yet.</p>
      <button type="button" onClick={props.onClose}>
        Close
      </button>
    </section>
  );
}
