// The line of a form with an edit when the values in the core changed
// meanwhile (docs/design-phone.md, section 11.2; phone issue 1.3). The form
// keeps the text of the user. "Use the new values" puts the values of the
// core into the form. A save writes only what the form writes today.

import type { JSX } from "react";
import "./settings.css";

/** The sentence of the design (section 11.2). */
export const CHANGED_ELSEWHERE = "This changed on another device.";

/** The button of the line (section 11.2). */
export const USE_NEW_VALUES = "Use the new values";

export type ChangedLineProps = {
  /** Puts the values of the core into the form. */
  onUse: () => void;
  disabled?: boolean | undefined;
};

export function ChangedLine(props: ChangedLineProps): JSX.Element {
  return (
    <div className="settings-changed" role="status">
      <p>{CHANGED_ELSEWHERE}</p>
      <button type="button" disabled={props.disabled === true} onClick={props.onUse}>
        {USE_NEW_VALUES}
      </button>
    </div>
  );
}
