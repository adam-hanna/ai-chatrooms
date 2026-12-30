// The setup of each test file (`test.setupFiles` in vite.config.ts). The app
// does not import this file.

import { afterEach } from "vitest";
import { checkFakeTimers } from "./state/testTimers";

// #540: start the number format of ICU before each test file, outside the
// time limit of each test. The first `toLocaleString("en-US")` of a new
// Node process took 7.5 ms on macOS (the second 0.02 ms), and it fell into
// the first click of a test of the view "Agents" (`sizeText` of
// `RowItem.tsx`), about 70 % of that click. On the Windows runner of CI that
// test took 0.5 to 6.4 s. This start is the probable cause; it is not
// proven on Windows.
(0).toLocaleString("en-US");

// After each test of each file: no fake timers stay on. This hook is
// registered first, so it runs after the `afterEach` hooks of the test file.
afterEach(() => {
  checkFakeTimers();
});
