// @vitest-environment node
// Rules for the test files of the UI. The tests read each test file as text.

import { expect, test } from "vitest";

const testFiles = import.meta.glob<string>("/src/**/*.test.{ts,tsx}", {
  query: "?raw",
  import: "default",
  eager: true,
});

/** A test file renders React when it imports React Testing Library or is a `.tsx` file. */
function renders(path: string, text: string): boolean {
  return path.endsWith(".tsx") || text.includes('from "@testing-library/react"');
}

test("the glob finds the test files", () => {
  const paths = Object.keys(testFiles);
  expect(paths.length).toBeGreaterThan(5);
  expect(paths).toContain("/src/App.test.tsx");
});

test("each test file that renders React calls failOnConsoleErrors() at the top level", () => {
  // Vitest runs with no globals, so nothing else tells React that the tests
  // use act(). Without this call an update outside act() gives no warning and
  // passes unseen (src/state/testingDom.ts).
  const missing = Object.entries(testFiles)
    .filter(([path, text]) => renders(path, text))
    .filter(([, text]) => !/^failOnConsoleErrors\(\);$/m.test(text))
    .map(([path]) => path);
  expect(missing).toEqual([]);
});

test("no test file waits on a clock", () => {
  // The fake core answers with promises: settle() and flushPromises() drain
  // them. A wait on a clock (waitFor, findBy*, setTimeout, fake timers) makes
  // a test slow and flaky under load (PR #87, review round 2).
  const clock = /\b(waitFor|findBy[A-Z]\w*|findAllBy[A-Z]\w*|setTimeout|useFakeTimers)\b/;
  const own = (path: string) => path !== "/src/state/testGuards.test.ts";
  const waiting = Object.entries(testFiles)
    .filter(([path, text]) => own(path) && renders(path, text) && clock.test(text))
    .map(([path]) => path);
  expect(waiting).toEqual([]);
});
