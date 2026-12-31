// The answer "The app is locked" (docs/design-phone.md, section 16.1; phone
// issue 4.1, point 3 of PR #609). The phone Rust refuses each command while
// the app is locked, with the kind `unavailable` and the text `LOCKED_TEXT`.
// The UI then shows the lock screen, not an error. The transport of the phone
// (`src/phone/core/transport.ts`) gives each answer to `watchLocked`, and the
// shell of the phone listens with `onLockedAnswer`.
//
// This file imports only the error helpers of `src/core/`, so that the
// transport, the fake core of the browser and the tests can read it.

import { errorKey } from "../../core/coreText";
import { isCommandError } from "../../core/errors";

/** `lock::LOCKED` of `mobile/src-tauri/src/lock.rs` (`lockedAnswer.test.ts` compares them). */
export const LOCKED_TEXT = "The app is locked. Unlock it first.";

/** True when `reason` is the answer of a locked app. */
export function isLockedAnswer(reason: unknown): boolean {
  return (
    isCommandError(reason) &&
    errorKey(reason) === errorKey({ kind: "unavailable", message: LOCKED_TEXT })
  );
}

const listeners = new Set<() => void>();

/** Calls `listener` at each answer of a locked app. Returns the function that stops. */
export function onLockedAnswer(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * Gives `answer` back unchanged. When it fails with the answer of a locked
 * app, each listener of `onLockedAnswer` hears it first.
 */
export function watchLocked<T>(answer: Promise<T>): Promise<T> {
  return answer.catch((reason: unknown) => {
    if (isLockedAnswer(reason)) {
      for (const listener of [...listeners]) {
        listener();
      }
    }
    throw reason;
  });
}
