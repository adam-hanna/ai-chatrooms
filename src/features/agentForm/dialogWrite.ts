// The writes of the parts of an agent dialog (phone issue 3.3). A part
// (the Remove of a rule) says that its write runs, and the dialog is busy
// until it ends: Escape and the back gesture of the phone do not close it.

import { createContext, useContext, useEffect } from "react";

/**
 * A write of a part of the dialog (the Remove of a rule): while it holds,
 * the dialog is busy, so Escape and the back gesture do not close it.
 * `null` outside of an agent dialog.
 */
export const DialogWriteContext = createContext<{ hold(): () => void } | null>(null);

/** Says to the agent dialog around this part that a write runs while `busy`. */
export function useDialogWrite(busy: boolean): void {
  const dialog = useContext(DialogWriteContext);
  useEffect(() => {
    if (!busy || dialog === null) return;
    return dialog.hold();
  }, [busy, dialog]);
}
