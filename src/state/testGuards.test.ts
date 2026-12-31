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
// 3. Fake timers are allowed: they remove the clock. `src/testSetup.ts` (the
//    setup file of each test file) fails a test that leaves them on, at run
//    time (`checkFakeTimers`, src/state/testTimers.ts).
//
// A test helper is a module that a test file or the setup file imports, and
// that the app (from `src/main.tsx`) does not import. The rules find them by
// the import graph, not by a name.
//
// Two more rules are for the code of the app (each file that is not a test
// file or a helper). A text of the core can hold a home directory, and with it
// the name of the user account (issue #147):
//
// 4. Only src/core/errors.ts and src/core/coreText.ts read the property
//    `message`. Each other part shows the text of a core error through
//    `errorText`, which gives each home directory as `~`. Errors of the form
//    have a `text`, not a `message`, so that the rule needs no exception.
// 5. Each read of `install.path` (the path of a CLI) is the whole argument of
//    `shortenHome(…)`.
//
// Rule 4 is about the property `message`, not about a variable with the name
// `message` (a `MessageView`): a spread (`...message.to`) is not a read.
//
// Not found by rules 4 and 5: a destructuring (`const { message } = error`),
// an alias of the object (`const i = status.install; i.path`), and a text of
// the whole error (`String(error)`, `${error}`).
//
// The text of an `error` activity (`member://activity`) is also a text of the
// core. The reducer shortens it, and `ACTIVITY_TEXT_SOURCE` in
// src/state/reducer.ts makes each new activity kind name the source of its
// text (src/state/reducer.test.ts tests each kind).

import { describe, expect, test } from "vitest";
import viteConfig from "../../vite.config.ts?raw";
import { PHONE_BROWSER_MODULES, PHONE_MODULES } from "../phone/modules";

const sources = import.meta.glob<string>("/src/**/*.{ts,tsx}", {
  query: "?raw",
  import: "default",
  eager: true,
});

function isTest(path: string): boolean {
  return /\.test\.tsx?$/.test(path);
}

/** The setup files of Vitest, from `test.setupFiles` in vite.config.ts. */
function setupFiles(config: string): string[] {
  const list = /setupFiles:\s*\[([^\]]*)\]/.exec(config)?.[1] ?? "";
  return [...list.matchAll(/["']([^"']+)["']/g)].map((match) => `/${match[1] ?? ""}`);
}

/** Joins a relative import to the path of the file that has it. */
function joinPath(from: string, spec: string): string {
  const parts = from.split("/").slice(0, -1);
  for (const part of spec.split("/")) {
    if (part === "..") {
      parts.pop();
    } else if (part !== ".") {
      parts.push(part);
    }
  }
  return parts.join("/");
}

/**
 * The files that a file imports with a relative path: `import … from`,
 * `export … from`, `import "…"` and `import(…)` (also with a template string
 * with no `${…}`). With `values`, a type-only import (`import type`,
 * `export type … from`) does not count: it has no effect at run time.
 *
 * Also the path of `vi.mock`, `vi.doMock`, `vi.importActual` and
 * `vi.importMock`, and each file that a relative `import.meta.glob` pattern
 * matches. Not found: an import path that is computed at run time.
 */
function importsOf(
  path: string,
  text: string,
  files: Record<string, string>,
  values = false,
): string[] {
  const found: string[] = [];
  const source = values ? text.replace(/^\s*(?:import|export)\s+type\b[^;]*;/gm, "") : text;
  const specs = [
    ...source.matchAll(/(?:from|import)\s*\(?\s*["'`](\.{1,2}\/[^"'`?$]+)["'`]/g),
    ...source.matchAll(
      /\b(?:mock|doMock|importActual|importMock)\s*(?:<[^>]*>)?\(\s*["'`](\.{1,2}\/[^"'`?$]+)["'`]/g,
    ),
  ];
  for (const pattern of globPatterns(source)) {
    const matcher = globToRegExp(joinPath(path, pattern));
    found.push(...Object.keys(files).filter((file) => matcher.test(file)));
  }
  for (const match of specs) {
    // Vite and tsc resolve `./x.js` to `./x.ts` (or `.tsx`).
    const base = joinPath(path, (match[1] ?? "").replace(/\.jsx?$/, ""));
    const hit = ["", ".ts", ".tsx", "/index.ts", "/index.tsx"]
      .map((ending) => base + ending)
      .find((candidate) => candidate in files);
    if (hit !== undefined) {
      found.push(hit);
    }
  }
  return found;
}

/** The relative patterns of each `import.meta.glob` call (one string, or an array of strings). */
function globPatterns(source: string): string[] {
  const patterns: string[] = [];
  for (const call of source.matchAll(
    /import\.meta\.glob\s*(?:<[^>]*>)?\(\s*(\[[^\]]*\]|["'`][^"'`]*["'`])\s*(,\s*\{[^}]*\})?/g,
  )) {
    // A glob with a `query` (for example `?raw`) reads files as text and runs
    // no code of them.
    if (/\bquery\s*:/.test(call[2] ?? "")) {
      continue;
    }
    for (const literal of (call[1] ?? "").matchAll(/["'`](\.{1,2}\/[^"'`]+)["'`]/g)) {
      patterns.push(literal[1] ?? "");
    }
  }
  return patterns;
}

/**
 * A glob pattern as a regular expression: `**` is any path, `*` any part of a
 * name, and `{a,b}` one of the parts. Not handled: `?`, `[…]`, negated
 * patterns, and patterns from the root (`/src/…`).
 */
function globToRegExp(pattern: string): RegExp {
  let out = "";
  for (let index = 0; index < pattern.length; index += 1) {
    const char = pattern[index] ?? "";
    if (char === "*" && pattern[index + 1] === "*") {
      out += ".*";
      index += pattern[index + 2] === "/" ? 2 : 1;
    } else if (char === "*") {
      out += "[^/]*";
    } else if (char === "{") {
      out += "(?:";
    } else if (char === "}") {
      out += ")";
    } else if (char === ",") {
      out += "|";
    } else {
      out += char.replace(/[.+?^$()|[\]\\]/g, "\\$&");
    }
  }
  return new RegExp(`^${out}$`);
}

/** Each file that `starts` reach through relative imports, the starts included. */
function reach(starts: string[], files: Record<string, string>, values = false): Set<string> {
  const seen = new Set<string>();
  const queue = starts.filter((path) => path in files);
  while (queue.length > 0) {
    const path = queue.pop() ?? "";
    if (seen.has(path)) {
      continue;
    }
    seen.add(path);
    queue.push(...importsOf(path, files[path] ?? "", files, values));
  }
  return seen;
}

/**
 * The roots of the app: `main.tsx`, and each module that the phone build
 * exchanges (phone issue 4.1). The phone build reaches its modules only
 * through the exchange of Vite, so the import graph of `main.tsx` does not
 * show them: with no root of their own, a module of the phone that a test
 * imports would count as a test helper, and the rules of the app code would
 * not read it.
 */
const APP_ROOTS = [
  "/src/main.tsx",
  ...Object.values(PHONE_MODULES).map((path) => `/${path}`),
  ...Object.values(PHONE_BROWSER_MODULES).map((path) => `/${path}`),
];

/**
 * The test helpers: each module that a test file or a setup file reaches
 * through relative imports, and that the app does not reach from `main.tsx`,
 * both at run time (type-only imports do not count on either side). A module that the app also
 * imports as a value is an app module, and the rules do not read it.
 */
function testHelpers(files: Record<string, string>, setup: string[]): Set<string> {
  const app = reach(APP_ROOTS, files, true);
  const roots = [...Object.keys(files).filter(isTest), ...setup];
  const helpers = new Set<string>();
  for (const path of reach(roots, files, true)) {
    if (!isTest(path) && !app.has(path)) {
      helpers.add(path);
    }
  }
  return helpers;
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
    // An alias by destructuring: `const { setTimeout: later } = globalThis`.
    ...(body.match(/\{[^}]*\b(setTimeout|setInterval|requestAnimationFrame)\s*:/g) ?? []),
    // The timers of Node, for example `setTimeout` of "node:timers/promises".
    ...(text.match(/from\s+["'](node:)?timers(\/promises)?["']/g) ?? []),
  ];
  return [...new Set(found.map((item) => item.replace(/\s+/g, "")))];
}

/** An import of Vitest or React Testing Library: `from`, `import "…"` or `import(…)`, also a subpath. */
const TEST_LIBRARY =
  /(?:from|import)\s*\(?\s*["'](vitest|@testing-library\/[\w-]+)(?:\/[\w./-]+)?["']/;

/** The modules of the app (from `main.tsx`, at run time) that import a test library. */
function testCodeInApp(files: Record<string, string>): string[] {
  return [...reach(["/src/main.tsx"], files, true)].filter((path) =>
    TEST_LIBRARY.test(files[path] ?? ""),
  );
}

/**
 * Uses the types or the modules of Node. One `/// <reference types="node" />`
 * in a file of `tsconfig.app.json` gives the Node globals to each file of the
 * app, so `process` or `Buffer` would pass the type check and fail in the
 * WebView (review of PR #146, P2-2).
 */
function usesNode(text: string): boolean {
  return (
    /\/\/\/\s*<reference\s+types\s*=\s*["']node["']/.test(text) ||
    /(?:from|import)\s*\(?\s*["']node:[\w/]+["']/.test(text)
  );
}

/** The files of the app that may read `message`: they make a `CoreError` or give its text. */
const MESSAGE_READERS = new Set(["/src/core/errors.ts", "/src/core/coreText.ts"]);

/**
 * The reads of the property `message` in a file: `.message`, `?.message` and
 * `["message"]`. Not a spread of a variable (`...message.to`): the dot of a
 * read has no `..` before it (review round 1 of PR #148, P1-1).
 */
function messageReads(text: string): string[] {
  return [
    ...(code(text).match(/(?<!\.\.)\??\.\s*message\b/g) ?? []),
    ...(text.match(/\[\s*["'`]message["'`]\s*\]/g) ?? []),
  ];
}

/** The reads of `install.path` in a file that are not the whole argument of `shortenHome(…)`. */
function rawInstallPaths(text: string): string[] {
  return (
    code(text)
      .replace(/\bshortenHome\(\s*[\w$.?]*\binstall\s*\??\.\s*path\s*\)/g, "")
      .match(/\binstall\s*\??\.\s*path\b/g) ?? []
  );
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
    expect(clockWaits("const re = /[/*]/;\nawait sleep(5);\n// */")).toEqual(["sleep("]);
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
      "const { setTimeout: later } = globalThis; await new Promise((r) => later(r, 20));",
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

  test("a helper is found by the import graph, whatever its name (review round 1 of PR #135, P2-2)", () => {
    const files: Record<string, string> = {
      "/src/main.tsx": 'import { App } from "./App";',
      "/src/App.tsx": 'import { run } from "./state/controller";',
      "/src/state/controller.ts": 'import type { X } from "./types";',
      "/src/state/types.ts": "",
      "/src/zz/pause.ts":
        "export const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));",
      "/src/zz/more.ts": 'export * from "./pause";',
      "/src/zz/pause.test.ts":
        'import { pause } from "./more";\nimport { run } from "../state/controller";',
      "/src/setup.ts": 'import "./zz/setupOnly";',
      "/src/zz/setupOnly.ts": "",
    };
    expect([...testHelpers(files, ["/src/setup.ts"])].sort()).toEqual([
      "/src/setup.ts",
      "/src/zz/more.ts",
      "/src/zz/pause.ts",
      "/src/zz/setupOnly.ts",
    ]);
    expect(clockWaits(files["/src/zz/pause.ts"] ?? "")).toEqual(["setTimeout("]);
  });

  test("vi.mock, vi.importActual and import.meta.glob reach a helper (issue #137)", () => {
    const files: Record<string, string> = {
      "/src/main.tsx": "",
      "/src/zz/mocked.ts": "",
      "/src/zz/actual.ts": "",
      "/src/zz/pause.ts": "",
      "/src/zz/pages/one.ts": "",
      "/src/zz/other.ts": "",
      "/src/zz/a.test.ts": [
        'vi.mock("./mocked", async () => ({}));',
        'const real = await vi.importActual<typeof import("./x")>("./actual");',
        'const all = import.meta.glob("./pau*.ts", { eager: true });',
        'const deep = import.meta.glob(["./pages/**/*.ts"]);',
      ].join("\n"),
    };
    expect([...testHelpers(files, [])].sort()).toEqual([
      "/src/zz/actual.ts",
      "/src/zz/mocked.ts",
      "/src/zz/pages/one.ts",
      "/src/zz/pause.ts",
    ]);
  });

  test("globs: braces, two levels, a * that does not cross a directory, and no ?raw glob (review of PR #146)", () => {
    const files: Record<string, string> = {
      "/src/main.tsx": "",
      "/src/zz/a.ts": "",
      "/src/zz/b.ts": "",
      "/src/zz/c.ts": "",
      "/src/zz/deep/one/two.ts": "",
      "/src/zz/nested/deep.ts": "",
      "/src/zz/text.ts": "",
      "/src/zz/a.test.ts": [
        'const some = import.meta.glob("./{a,b}.ts");',
        'const deep = import.meta.glob("./deep/**/*.ts");',
        'const flat = import.meta.glob("./n*.ts");',
        'const raw = import.meta.glob<string>("./text.ts", { query: "?raw", import: "default" });',
      ].join("\n"),
    };
    // Not c.ts (no brace), not nested/deep.ts (`*` stays in one directory), not text.ts (?raw).
    expect([...testHelpers(files, [])].sort()).toEqual([
      "/src/zz/a.ts",
      "/src/zz/b.ts",
      "/src/zz/deep/one/two.ts",
    ]);
  });

  test("the app rule finds a test library also through a subpath and import()", () => {
    const tree = (text: string): Record<string, string> => ({
      "/src/main.tsx": 'import "./zz/helper";',
      "/src/zz/helper.ts": text,
    });
    for (const text of [
      'import { vi } from "vitest";',
      'export { vi } from "vitest";',
      'import { render } from "@testing-library/react/pure";',
      'const lib = await import("vitest");',
      'import "@testing-library/jest-dom";',
    ]) {
      expect(testCodeInApp(tree(text)), text).toEqual(["/src/zz/helper.ts"]);
    }
    expect(testCodeInApp(tree('import { useState } from "react";'))).toEqual([]);
  });

  test("the Node rule finds a type reference and an import of a Node module", () => {
    expect(usesNode('/// <reference types="node" />\nexport {};')).toBe(true);
    expect(usesNode('import { readFileSync } from "node:fs";')).toBe(true);
    expect(usesNode('const fs = await import("node:fs/promises");')).toBe(true);
    expect(usesNode('/// <reference types="vite/client" />')).toBe(false);
    expect(usesNode('import { x } from "./node";')).toBe(false);
  });

  test("a .js ending, a template import() and a type-only import of the app (review round 2, P3-2)", () => {
    const files: Record<string, string> = {
      "/src/main.tsx": 'import type { Pause } from "./zz/pause";\nimport { App } from "./App";',
      "/src/App.tsx": "",
      "/src/zz/pause.ts": "",
      "/src/zz/later.ts": "",
      "/src/zz/a.test.ts":
        'import { pause } from "./pause.js";\nconst later = await import(`./later`);',
    };
    expect([...testHelpers(files, [])].sort()).toEqual(["/src/zz/later.ts", "/src/zz/pause.ts"]);
  });

  test("the message rule finds each read of message, and not messages or a comment (issue #147)", () => {
    expect(messageReads("<p>{props.error.message}</p>")).toEqual([".message"]);
    expect(messageReads("const text = error?.message ?? '';")).toEqual(["?.message"]);
    expect(messageReads("show(error. message)")).toEqual([". message"]);
    expect(messageReads('show(error["message"])')).toEqual(['["message"]']);
    expect(messageReads("room.messages.length")).toEqual([]);
    expect(messageReads("// error.message\nconst a = 'x.message';")).toEqual([]);
    expect(messageReads("errorText(error)")).toEqual([]);
    // A spread of a variable with the name message is not a read (review round 1 of PR #148).
    expect(messageReads("[...message.to.filter((id) => id !== HUMAN)]")).toEqual([]);
    expect(messageReads("const next = { ...message, seq };")).toEqual([]);
    expect(messageReads("f(... message)")).toEqual([]);
    expect(messageReads("[...rows, error.message]")).toEqual([".message"]);
  });

  test("the path rule accepts only the whole argument of shortenHome (issue #147)", () => {
    expect(rawInstallPaths("shortenHome(status.install.path)")).toEqual([]);
    // \u0024 is "$": these are template strings in the scanned code.
    expect(rawInstallPaths("`\u0024{shortenHome(install.path)} (not found)`")).toEqual([]);
    expect(rawInstallPaths("`at \u0024{status.install.path}.`")).toEqual(["install.path"]);
    expect(rawInstallPaths("<dd>{install?.path}</dd>")).toEqual(["install?.path"]);
    expect(rawInstallPaths("shortenHome(install.path + suffix)")).toEqual(["install.path"]);
    expect(rawInstallPaths("shortenHome(status.install.path), status.install.path")).toEqual([
      "install.path",
    ]);
    expect(rawInstallPaths("status.install.state")).toEqual([]);
  });

  test("the setup files come from vite.config.ts", () => {
    expect(setupFiles(viteConfig)).toEqual(["/src/testSetup.ts"]);
  });
});

describe("the test files and the test helpers of the UI", () => {
  const tests = Object.entries(sources).filter(([path]) => isTest(path));
  const helpers = testHelpers(sources, setupFiles(viteConfig));
  const scanned = Object.entries(sources).filter(([path]) => isTest(path) || helpers.has(path));

  test("the glob finds the test files and the helpers", () => {
    const paths = scanned.map(([path]) => path);
    expect(tests.length).toBeGreaterThan(5);
    expect(paths).toContain("/src/App.test.tsx");
    for (const helper of [
      "/src/state/testing.ts",
      "/src/state/testingDom.ts",
      "/src/state/fakeCore.ts",
      "/src/features/room/testDoubles.tsx",
      "/src/state/testTimers.ts",
      "/src/testSetup.ts",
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

  test("no module of the app imports Vitest or React Testing Library (a helper in the app)", () => {
    expect(reach(["/src/main.tsx"], sources, true).size).toBeGreaterThan(5);
    expect(testCodeInApp(sources)).toEqual([]);
  });

  test("no file uses the types or the modules of Node (the app runs in a WebView)", () => {
    expect(
      Object.entries(sources)
        .filter(([, text]) => usesNode(text))
        .map(([path]) => path),
    ).toEqual([]);
  });

  test("no test file and no helper waits on the real clock", () => {
    const waiting = scanned
      .map(([path, text]) => [path, clockWaits(text)] as const)
      .filter(([, waits]) => waits.length > 0);
    expect(waiting).toEqual([]);
  });
});

describe("the texts of the core in the app (issue #147)", () => {
  const helpers = testHelpers(sources, setupFiles(viteConfig));
  const app = Object.entries(sources).filter(
    ([path]) => !isTest(path) && !helpers.has(path) && !path.startsWith("/src/bindings/"),
  );

  test("the scan finds the parts that show core errors and paths", () => {
    const paths = app.map(([path]) => path);
    for (const part of [
      "/src/App.tsx",
      "/src/features/room/RoomView.tsx",
      "/src/features/room/RoomControls.tsx",
      "/src/features/agentForm/providerText.ts",
      "/src/features/members/MemberCard.tsx",
      "/src/features/members/memberText.ts",
    ]) {
      expect(paths).toContain(part);
    }
    expect(paths).not.toContain("/src/state/fakeCore.ts");
  });

  test("only errors.ts and coreText.ts read message: the app shows a core error through errorText", () => {
    // The scan sees the reads of the two files that may read message.
    for (const reader of MESSAGE_READERS) {
      expect(messageReads(sources[reader] ?? "").length, reader).toBeGreaterThan(0);
    }
    const reads = app
      .filter(([path]) => !MESSAGE_READERS.has(path))
      .map(([path, text]) => [path, messageReads(text)] as const)
      .filter(([, found]) => found.length > 0);
    expect(reads).toEqual([]);
  });

  test("each install path that the app shows goes through shortenHome", () => {
    const raw = app
      .map(([path, text]) => [path, rawInstallPaths(text)] as const)
      .filter(([, found]) => found.length > 0);
    expect(raw).toEqual([]);
  });
});
