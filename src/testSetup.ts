// The setup of each test file (`test.setupFiles` in vite.config.ts). The app
// does not import this file.

import { afterEach } from "vitest";
import { checkFakeTimers } from "./state/testTimers";

// After each test of each file: no fake timers stay on. This hook is
// registered first, so it runs after the `afterEach` hooks of the test file.
afterEach(() => {
  checkFakeTimers();
});
