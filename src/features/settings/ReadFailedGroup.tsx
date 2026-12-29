// The failed read of one M4 settings group (docs/design-m4.md, sections 9
// and 14.3). The page shows it in the place of the group, so that the group
// does not go with no text.

import type { JSX } from "react";
import { errorText } from "../../core/coreText";
import type { CoreError } from "../../core/errors";

export type ReadFailedGroupProps = {
  title: string;
  error: CoreError;
  /** `true` when the group shows an older value: the read again failed. */
  stale: boolean;
  /** Reads each failed part again. Optional: with no call, the page shows no button. */
  onRetry?: (() => Promise<void>) | undefined;
};

export function ReadFailedGroup(props: ReadFailedGroupProps): JSX.Element {
  const text = (
    <p className="field-error" role="alert">
      {props.stale ? "The settings could not be read again" : "The settings could not be read"}:{" "}
      {errorText(props.error)}
    </p>
  );
  const retry = props.onRetry;
  const button = retry !== undefined && (
    <button type="button" onClick={() => void retry()}>
      Try again
    </button>
  );
  if (props.stale) {
    // The group shows below with its older value.
    return (
      <div className="settings-read-failed">
        {text}
        {button}
      </div>
    );
  }
  return (
    <fieldset className="settings-group">
      <legend>{props.title}</legend>
      {text}
      {button}
    </fieldset>
  );
}
