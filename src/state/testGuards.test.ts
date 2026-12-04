// @vitest-environment node
// Rules for the test files of the UI. The tests read each test file as text.
//
// 1. A test file that renders React calls `failOnConsoleErrors()` at the top
//    level. Vitest runs with no globals, so nothing else tells React that the
//    tests use act(): an update outside act() then gives no warning and passes
//    unseen (src/state/testingDom.ts).
// 2. No test file waits on the real clock: no `waitFor`, `findBy*`,
//    `findAllBy*`, `setTimeout(`, `setInterval(` or sleep helper. Such a wait
//    is slow and fails at random under load (PR #87, review round 2). The fake
//    core answers with promises, and `settle()` and `flushPromises()` drain
//    them.
// 3. Fake timers are allowed: they remove the clock. A file that installs them
//    restores the real timers, in an `afterEach` or in a `finally` of each test
//    that installs them, so that no test leaks fake timers into another.

import { describe, expect, test } from "vitest";

const testFiles = import.meta.glob<string>("/src/**/*.test.{ts,tsx}", {
  query: "?raw",
  import: "default",
  eager: true,
});

/** The text with no comments, so that a call in a comment does not count. */
function code(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:"'`\\])\/\/.*$/gm, "$1");
}

/** A test file renders React when it imports React Testing Library or is a `.tsx` file. */
function renders(path: string, text: string): boolean {
  return path.endsWith(".tsx") || code(text).includes('from "@testing-library/react"');
}

function callsFailOnConsoleErrors(text: string): boolean {
  return /^failOnConsoleErrors\(\);$/m.test(code(text));
}

/** The waits on the real clock in the text. */
function clockWaits(text: string): string[] {
  const found = code(text).match(
    /\b(waitFor|findBy[A-Z]\w*|findAllBy[A-Z]\w*|setTimeout|setInterval|sleep|delay)\(/g,
  );
  return [...new Set(found ?? [])];
}

/** `true` when each install of fake timers has a restore of the real timers. */
function restoresRealTimers(text: string): boolean {
  const body = code(text);
  const installs = body.match(/\buseFakeTimers\(/g)?.length ?? 0;
  if (installs === 0) {
    return true;
  }
  // An `afterEach` that restores covers each test of its scope.
  if (/afterEach\(\(\) => \{[^}]*\buseRealTimers\(\)/.test(body)) {
    return true;
  }
  // Else each install needs a `finally` that restores.
  const finallies = body.match(/finally \{[^}]*\buseRealTimers\(\)/g)?.length ?? 0;
  return finallies >= installs;
}

describe("the rules", () => {
  test("a call in a comment does not count", () => {
    expect(callsFailOnConsoleErrors("/*\nfailOnConsoleErrors();\n*/")).toBe(false);
    expect(callsFailOnConsoleErrors("// failOnConsoleErrors();")).toBe(false);
    expect(callsFailOnConsoleErrors("import x;\nfailOnConsoleErrors();\n")).toBe(true);
  });

  test("a wait on the real clock is found; fake timers and a type of setTimeout are not waits", () => {
    expect(clockWaits("await waitFor(() => 1);")).toEqual(["waitFor("]);
    expect(clockWaits("await screen.findByText('x');")).toEqual(["findByText("]);
    expect(clockWaits("await new Promise((r) => setTimeout(r, 10));")).toEqual(["setTimeout("]);
    expect(clockWaits("await sleep(5);")).toEqual(["sleep("]);
    expect(clockWaits("vi.useFakeTimers();\nvi.advanceTimersByTime(30_000);")).toEqual([]);
    expect(clockWaits("let t: ReturnType<typeof setTimeout>;")).toEqual([]);
    expect(clockWaits("// a comment about waitFor(...)")).toEqual([]);
  });

  test("fake timers need a restore in an afterEach or in a finally of each install", () => {
    expect(restoresRealTimers("test('a', () => { vi.useFakeTimers(); });")).toBe(false);
    expect(
      restoresRealTimers(
        "afterEach(() => {\n  vi.useRealTimers();\n});\ntest('a', () => { vi.useFakeTimers(); });",
      ),
    ).toBe(true);
    expect(
      restoresRealTimers(
        "test('a', () => {\n  vi.useFakeTimers({ toFake: ['Date'] });\n  try {\n    x();\n  } finally {\n    vi.useRealTimers();\n  }\n});",
      ),
    ).toBe(true);
    expect(
      restoresRealTimers(
        "test('a', () => { vi.useFakeTimers(); try {} finally { vi.useRealTimers(); } });\ntest('b', () => { vi.useFakeTimers(); });",
      ),
    ).toBe(false);
    expect(restoresRealTimers("no timers here")).toBe(true);
  });
});

describe("the test files of the UI", () => {
  test("the glob finds the test files", () => {
    const paths = Object.keys(testFiles);
    expect(paths.length).toBeGreaterThan(5);
    expect(paths).toContain("/src/App.test.tsx");
  });

  test("each test file that renders React calls failOnConsoleErrors() at the top level", () => {
    const missing = Object.entries(testFiles)
      .filter(([path, text]) => renders(path, text) && !callsFailOnConsoleErrors(text))
      .map(([path]) => path);
    expect(missing).toEqual([]);
  });

  test("no test file waits on the real clock", () => {
    const waiting = Object.entries(testFiles)
      .map(([path, text]) => [path, clockWaits(text)] as const)
      .filter(([, waits]) => waits.length > 0);
    expect(waiting).toEqual([]);
  });

  test("each test file that installs fake timers restores the real timers", () => {
    const leaking = Object.entries(testFiles)
      .filter(([, text]) => !restoresRealTimers(text))
      .map(([path]) => path);
    expect(leaking).toEqual([]);
  });
});
