// The line of a form with an edit when the values in the core changed
// meanwhile (docs/design-phone.md, section 11.2; phone issue 1.3). The form
// keeps the text of the user. "Use the new values" puts the values of the
// core into the form. A save writes only what the form writes today.
//
// A new form (the wizard, Add agent) shows the same line with "OK" when the
// default preset changed: the button only closes the line.

import { type JSX, useState } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import "./settings.css";

/** The sentence of the design (section 11.2). */
export const CHANGED_ELSEWHERE = "This changed while this form was open.";

/** The button of the line in a form with an edit (section 11.2). */
export const USE_NEW_VALUES = "Use the new values";

/** The button of the line in a new form: it only closes the line (section 11.2). */
export const CLOSE_LINE = "OK";

export type ChangedLineProps = {
  /** Puts the values of the core into the form, or (with `button`) closes the line. */
  onUse: () => void;
  /** The text of the button. The default is "Use the new values". */
  button?: string | undefined;
  disabled?: boolean | undefined;
};

export function ChangedLine(props: ChangedLineProps): JSX.Element {
  return (
    <div className="settings-changed" role="status">
      <p>{CHANGED_ELSEWHERE}</p>
      <button type="button" disabled={props.disabled === true} onClick={props.onUse}>
        {props.button ?? USE_NEW_VALUES}
      </button>
    </div>
  );
}

/**
 * A new form (the New room wizard, Add agent) takes each new default that
 * the user did not change (docs/design-m3.md, section 12). A field that the
 * user chose never changes. A new default preset from another screen or
 * window must not come with no visible sign (phone issue 1.3): `changed` is
 * `true` when the default preset changed after the form saw the first one.
 * `seen` hides the line until the next change and changes no agent. The
 * first read of the defaults is no change.
 */
export function usePresetChange(defaults: AgentDefaults | undefined): {
  changed: boolean;
  seen: () => void;
} {
  const now = defaults?.permissionPreset;
  const [seenPreset, setSeenPreset] = useState(now);
  if (seenPreset === undefined && now !== undefined) {
    setSeenPreset(now);
  }
  return {
    changed: seenPreset !== undefined && now !== undefined && now !== seenPreset,
    seen: () => setSeenPreset(now),
  };
}
