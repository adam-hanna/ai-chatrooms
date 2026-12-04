// The check that no test leaves fake timers on. `src/testSetup.ts` runs it
// after each test of each file. The app does not import this file.

import { vi } from "vitest";

/**
 * Fails when fake timers are still on after a test, and turns them off first,
 * so that the next test gets real timers. A test that installs fake timers
 * restores them itself: with `vi.useRealTimers()` in an `afterEach` of its
 * `describe` or of its file, or in a `finally`. The hooks of the setup file run
 * after the hooks of the test file, so this check sees the result of them.
 */
export function checkFakeTimers(): void {
  if (!vi.isFakeTimers()) {
    return;
  }
  vi.useRealTimers();
  throw new Error(
    "the test left fake timers on: call vi.useRealTimers() in an afterEach or in a finally",
  );
}
