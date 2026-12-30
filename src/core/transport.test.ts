// The UI seam (docs/design-phone.md, section 4.3). `src/core/transport.ts` is
// the only file of the desktop build that imports `@tauri-apps/api`, and
// `src/phone/core/transport.ts` the only file of the phone build. This test
// fails on a literal with `@tauri-apps/` (an import, an export, a dynamic
// import, a `require`) in each other file of `src/` that is not a test, and on
// the name `__TAURI` (the globals of Tauri, such as `__TAURI_INTERNALS__`) in
// its code or its literals. It reads each script file: `.ts`, `.tsx`, `.mts`,
// `.cts`, `.js`, `.jsx`, `.mjs` and `.cjs`.

import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, test } from "vitest";
import { appSources, scanSource } from "./sourceScan";
import { transport } from "./transport";

/** The two files that may import Tauri. */
const ALLOWED = new Set(["src/core/transport.ts", "src/phone/core/transport.ts"]);

const TAURI = /@tauri-apps\/|__TAURI/;

/** The name of a global of Tauri in the code. */
const TAURI_GLOBAL = /__TAURI/g;

const FILES = import.meta.glob<string>(["/src/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}"], {
  query: "?raw",
  import: "default",
  eager: true,
});

/**
 * Each literal text that names a Tauri package or global in `source`, and
 * each name of a Tauri global in its code, as `line: text`.
 */
function tauriImports(source: string, jsx: boolean): string[] {
  const scanned = scanSource(source, jsx);
  const found = scanned.literals
    .filter((literal) => TAURI.test(literal.text))
    .map((literal) => ({ line: literal.line, text: literal.text }));
  for (const match of scanned.code.matchAll(TAURI_GLOBAL)) {
    const line = scanned.code.slice(0, match.index).split("\n").length;
    found.push({ line, text: "__TAURI" });
  }
  return found.sort((a, b) => a.line - b.line).map((item) => `${item.line}: ${item.text}`);
}

/** A file with JSX: `.tsx` and `.jsx`. */
function hasJsx(path: string): boolean {
  return /\.[jt]sx$/.test(path);
}

afterEach(() => {
  clearMocks();
});

describe("the transport", () => {
  test("the scanner finds an import, an export and a dynamic import of Tauri", () => {
    const source = [
      'import { invoke } from "@tauri-apps/api/core";',
      "// @tauri-apps/api in a comment",
      "export { listen } from '@tauri-apps/api/event';",
      'const mod = await import("@tauri-apps/api/window");',
      'const text = "tauri";',
      'const opener = require("@tauri-apps/plugin-opener");',
      "(window as unknown as { __TAURI_INTERNALS__: X }).__TAURI_INTERNALS__.invoke(c);",
      'const key = "__TAURI_INTERNALS__";',
      "// __TAURI_INTERNALS__ in a comment",
    ].join("\n");
    expect(tauriImports(source, false)).toEqual([
      "1: @tauri-apps/api/core",
      "3: @tauri-apps/api/event",
      "4: @tauri-apps/api/window",
      "6: @tauri-apps/plugin-opener",
      "7: __TAURI",
      "7: __TAURI",
      "8: __TAURI_INTERNALS__",
    ]);
  });

  test("only the transport files import Tauri", () => {
    const sources = appSources(FILES, "/src/");
    expect(sources.size).toBeGreaterThan(20);
    for (const path of ALLOWED) {
      // An allowed file that no longer exists or no longer imports Tauri goes from the list.
      const text = sources.get(path);
      expect(text, path).toBeDefined();
      expect(tauriImports(text ?? "", false), path).not.toEqual([]);
    }
    const found: string[] = [];
    for (const [path, text] of sources) {
      expect(scanSource(text, hasJsx(path)).complete, path).toBe(true);
      if (ALLOWED.has(path)) {
        continue;
      }
      for (const item of tauriImports(text, hasJsx(path))) {
        found.push(`${path}:${item}`);
      }
    }
    expect(found).toEqual([]);
  });

  test("a call sends the command with its arguments", async () => {
    const calls: [string, unknown][] = [];
    mockIPC((command, args) => {
      calls.push([command, args]);
      return { ok: true };
    });
    await expect(transport.call("list_rooms", { refresh: true })).resolves.toEqual({ ok: true });
    expect(calls).toEqual([["list_rooms", { refresh: true }]]);
  });

  test("a listener gets the payload of the event, until it stops", async () => {
    mockIPC(() => null, { shouldMockEvents: true });
    const seen: unknown[] = [];
    const stop = await transport.listen("room://changed", (payload) => seen.push(payload));
    await emit("room://changed", { id: "r1" });
    stop();
    await emit("room://changed", { id: "r2" });
    expect(seen).toEqual([{ id: "r1" }]);
  });
});
