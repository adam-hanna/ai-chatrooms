// "Open in window" (#459, docs/design-agent-view.md, section 3.1 and A2):
// the member card and the transcript drawer open the agent window of a
// member. The core makes the window, or focuses it when it exists.

import { type JSX, useState } from "react";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { ERROR_TEXT_LIMIT, firstChars } from "../members/memberText";

/** The text of the button. */
export const OPEN_IN_WINDOW = "Open in window";

/**
 * A button that calls `onOpen`. It is busy until the call ends, and shows
 * the error of a failed call under it.
 */
export function OpenWindowButton(props: {
  onOpen: () => Promise<void>;
  /** The accessible name, when the button text alone does not name the member. */
  label?: string | undefined;
}): JSX.Element {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  async function open(): Promise<void> {
    if (busy) {
      return;
    }
    setBusy(true);
    setFailure(null);
    try {
      await props.onOpen();
    } catch (reason: unknown) {
      setFailure(firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT));
    } finally {
      setBusy(false);
    }
  }
  return (
    <>
      <button
        type="button"
        aria-label={props.label}
        aria-disabled={busy}
        onClick={() => void open()}
      >
        {OPEN_IN_WINDOW}
      </button>
      {failure !== null && (
        <span className="field-error" role="alert">
          The window could not open: {failure}
        </span>
      )}
    </>
  );
}
