// @vitest-environment node
// Rules for the test files of the UI and for their helper modules. The tests
// read each file as text, with its comments removed.
//
// 1. A test file that renders React calls `failOnConsoleErrors()` at the top
//    level. Vitest runs with no globals, so nothing else tells React that the
//    tests use act(): an update outside act() then gives no warning and passes
//    unseen (src/state/testingDom.ts).
// 2. No test file and no test helper waits on the real clock: no `waitFor`,
//    `waitForElementToBeRemoved`, `findBy*`, `findAllBy*`,
//    `waitUntil`, `requestAnimationFrame`, `setTimeout`, `setInterval`, sleep
//    or delay helper, no alias of a timer function, and no import from
//    `timers`. Such a wait is slow and fails at random under load (PR #87,
//    review round 2). The fake core answers with promises, and `settle()` and
//    `flushPromises()` drain them.
// 3. Fake timers are allowed: they remove the clock. A test that installs
//    them restores the real timers. `failOnConsoleErrors()` checks this at
//    run time after each test (it restores them and fails the test). A test
//    file that does not call it restores them in an `afterEach` or in a
//    `finally` of each install.

import { describe, expect, test } from "vitest";

const sources = import.meta.glob<string>("/src/**/*.{ts,tsx}", {
  query: "?raw",
  import: "default",
  eager: true,
});

function isTest(path: string): boolean {
  return /\.test\.tsx?$/.test(path);
}

/**
 * A test helper: a module that the tests import and the app does not. It has
 * a name that starts with `test` or `fake`, or it imports Vitest or React
 * Testing Library.
 */
function isHelper(path: string, text: string): boolean {
  if (isTest(path) || path.startsWith("/src/bindings/")) {
    return false;
  }
  return (
    /\/(test|fake)[A-Za-z]*\.tsx?$/.test(path) ||
    /from\s+["'](vitest|@testing-library\/[\w-]+)["']/.test(text)
  );
}

/**
 * The code of a file with no comments. Strings and regular expressions become
 * empty, so that a `//` or a `/*` in them does not hide code. The code in a
 * `${…}` of a template string stays.
 */
function code(text: string): string {
  let out = "";
  let last = "";
  let index = 0;
  const skipQuoted = (quote: string): void => {
    index += 1;
    while (index < text.length && text[index] !== quote) {
      index += text[index] === "\\" ? 2 : 1;
    }
    index += 1;
  };
  const template = (): void => {
    index += 1;
    out += "``";
    while (index < text.length && text[index] !== "`") {
      if (text[index] === "\\") {
        index += 2;
      } else if (text[index] === "$" && text[index + 1] === "{") {
        let depth = 1;
        let inner = "";
        index += 2;
        while (index < text.length && depth > 0) {
          const char = text[index] ?? "";
          depth += char === "{" ? 1 : char === "}" ? -1 : 0;
          if (depth > 0) {
            inner += char;
          }
          index += 1;
        }
        out += ` ${code(inner)} `;
      } else {
        index += 1;
      }
    }
    index += 1;
  };
  while (index < text.length) {
    const char = text[index] ?? "";
    const next = text[index + 1] ?? "";
    if (char === "/" && next === "/") {
      while (index < text.length && text[index] !== "\n") {
        index += 1;
      }
    } else if (char === "/" && next === "*") {
      const end = text.indexOf("*/", index + 2);
      index = end < 0 ? text.length : end + 2;
      out += " ";
    } else if (char === '"' || char === "'") {
      skipQuoted(char);
      out += `${char}${char}`;
      last = char;
    } else if (char === "`") {
      template();
      last = "`";
    } else if (char === "/" && (last === "" || /[(,=:[!&|?{};+\-*%<>~^]/.test(last))) {
      // A regular expression.
      index += 1;
      let inClass = false;
      while (index < text.length && text[index] !== "\n") {
        const inner = text[index];
        if (inner === "\\") {
          index += 2;
          continue;
        }
        if (inner === "[") {
          inClass = true;
        } else if (inner === "]") {
          inClass = false;
        } else if (inner === "/" && !inClass) {
          break;
        }
        index += 1;
      }
      index += 1;
      while (index < text.length && /[a-z]/i.test(text[index] ?? "")) {
        index += 1;
      }
      out += '""';
      last = '"';
    } else {
      out += char;
      if (!/\s/.test(char)) {
        last = char;
      }
      index += 1;
    }
  }
  return out;
}

/** A test file renders React when it imports React Testing Library or is a `.tsx` file. */
function renders(path: string, text: string): boolean {
  return path.endsWith(".tsx") || /from\s+["']@testing-library\/react["']/.test(text);
}

function callsFailOnConsoleErrors(text: string): boolean {
  return /^failOnConsoleErrors\(\);$/m.test(code(text));
}

/** The waits on the real clock in a file. */
function clockWaits(text: string): string[] {
  const body = code(text);
  const found = [
    ...(body.match(
      /\b(waitFor|waitForElementToBeRemoved|findBy\w+|findAllBy\w+|waitUntil|requestAnimationFrame|setTimeout|setInterval|sleep|delay)\s*\(/g,
    ) ?? []),
    // An alias of a timer function: `const later = globalThis.setTimeout`.
    ...(body.match(
      /[=:,(]\s*(globalThis\.|window\.)?(setTimeout|setInterval|requestAnimationFrame)\b(?!\s*\()/g,
    ) ?? []),
    // The timers of Node, for example `setTimeout` of "node:timers/promises".
    ...(text.match(/from\s+["'](node:)?timers(\/promises)?["']/g) ?? []),
  ];
  return [...new Set(found.map((item) => item.replace(/\s+/g, "")))];
}

/** `true` when each install of fake timers has a restore of the real timers. */
function restoresRealTimers(text: string): boolean {
  const body = code(text);
  const installs = body.match(/\buseFakeTimers\s*\(/g)?.length ?? 0;
  if (installs === 0 || callsFailOnConsoleErrors(text)) {
    // `failOnConsoleErrors()` checks the restore at run time.
    return true;
  }
  if (/afterEach\(\s*(async\s*)?\(\)\s*=>\s*(\{[^}]*)?\b(vi\.)?useRealTimers\(\)/.test(body)) {
    return true;
  }
  const finallies = body.match(/finally\s*\{[^}]*\buseRealTimers\(\)/g)?.length ?? 0;
  return finallies >= installs;
}

describe("the rules", () => {
  test("a call in a comment does not count, and a string with // or /* hides no code", () => {
    expect(callsFailOnConsoleErrors("/*\nfailOnConsoleErrors();\n*/")).toBe(false);
    expect(callsFailOnConsoleErrors("// failOnConsoleErrors();")).toBe(false);
    expect(callsFailOnConsoleErrors("import x;\nfailOnConsoleErrors();\n")).toBe(true);
    expect(
      clockWaits('expect("a // b").toBe("a // b"); await new Promise((r) => setTimeout(r, 20));'),
    ).toEqual(["setTimeout("]);
    expect(
      clockWaits('const pattern = "src/*";\nawait sleep(20);\nconst x = 1; /* end */'),
    ).toEqual(["sleep("]);
    expect(clockWaits("const re = /\\/\\*/;\nawait sleep(5);\n// */")).toEqual(["sleep("]);
    expect(clockWaits(`const text = \`a $${"{"}await sleep(1)} b\`;`)).toEqual(["sleep("]);
  });

  test("each kind of wait on the real clock is found", () => {
    const waits = [
      "await waitFor(() => 1);",
      "await waitForElementToBeRemoved(() => x);",
      "await screen.findByText('x');",
      "await screen.findAllByRole('row');",
      "await vi.waitUntil(() => true);",
      "requestAnimationFrame(() => undefined);",
      "await new Promise((r) => setTimeout(r, 10));",
      "await new Promise((r) => setTimeout (r, 10));",
      "window.setTimeout(r, 10);",
      "setInterval(f, 10);",
      "await sleep(5);",
      "await delay(5);",
      "const later = globalThis.setTimeout; later(r, 20);",
      'import { setTimeout as pause } from "node:timers/promises";',
    ];
    for (const wait of waits) {
      expect(clockWaits(wait), wait).not.toEqual([]);
    }
  });

  test("fake timers, a type of setTimeout and a helper whose name starts with waitFor are not waits", () => {
    expect(clockWaits("await waitForCall(core, 'getRoom');")).toEqual([]);
    expect(clockWaits("vi.useFakeTimers();\nvi.advanceTimersByTime(30_000);")).toEqual([]);
    expect(clockWaits("let t: ReturnType<typeof setTimeout>;")).toEqual([]);
    expect(clockWaits("// a comment about waitFor(...)")).toEqual([]);
  });

  test("a file with fake timers and no failOnConsoleErrors() restores them in an accepted form", () => {
    const install = "test('a', () => { vi.useFakeTimers(); });";
    expect(restoresRealTimers(install)).toBe(false);
    expect(restoresRealTimers(`afterEach(() => {\n  vi.useRealTimers();\n});\n${install}`)).toBe(
      true,
    );
    expect(restoresRealTimers(`afterEach(() => vi.useRealTimers());\n${install}`)).toBe(true);
    expect(
      restoresRealTimers(`afterEach(async () => {\n  vi.useRealTimers();\n});\n${install}`),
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
    expect(restoresRealTimers(`failOnConsoleErrors();\n${install}`)).toBe(true);
    expect(restoresRealTimers("no timers here")).toBe(true);
  });

  test("a helper is found by its name or by its imports", () => {
    expect(isHelper("/src/features/timeline/testLayout.ts", "")).toBe(true);
    expect(isHelper("/src/state/fakeCore.ts", "")).toBe(true);
    expect(isHelper("/src/zz/pause.ts", 'import { vi } from "vitest";')).toBe(true);
    expect(isHelper("/src/zz/wait.ts", 'import { act } from "@testing-library/react";')).toBe(true);
    expect(isHelper("/src/state/controller.ts", 'import { x } from "./gate";')).toBe(false);
    expect(isHelper("/src/state/testing.test.ts", "")).toBe(false);
  });
});

describe("the test files and the test helpers of the UI", () => {
  const tests = Object.entries(sources).filter(([path]) => isTest(path));
  const scanned = Object.entries(sources).filter(
    ([path, text]) => isTest(path) || isHelper(path, text),
  );

  test("the glob finds the test files and the helpers", () => {
    const paths = scanned.map(([path]) => path);
    expect(tests.length).toBeGreaterThan(5);
    expect(paths).toContain("/src/App.test.tsx");
    for (const helper of [
      "/src/state/testing.ts",
      "/src/state/testingDom.ts",
      "/src/state/fakeCore.ts",
      "/src/features/room/testDoubles.tsx",
    ]) {
      expect(paths).toContain(helper);
    }
  });

  test("each test file that renders React calls failOnConsoleErrors() at the top level", () => {
    const missing = tests
      .filter(([path, text]) => renders(path, text) && !callsFailOnConsoleErrors(text))
      .map(([path]) => path);
    expect(missing).toEqual([]);
  });

  test("no test file and no helper waits on the real clock", () => {
    const waiting = scanned
      .map(([path, text]) => [path, clockWaits(text)] as const)
      .filter(([, waits]) => waits.length > 0);
    expect(waiting).toEqual([]);
  });

  test("each test file that installs fake timers restores the real timers", () => {
    const leaking = tests.filter(([, text]) => !restoresRealTimers(text)).map(([path]) => path);
    expect(leaking).toEqual([]);
  });
});
