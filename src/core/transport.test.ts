// The UI seam (docs/design-phone.md, section 4.3). `src/core/transport.ts` is
// the only file of the desktop build that imports `@tauri-apps/api`, and
// `src/phone/core/transport.ts` the only file of the phone build. This test
// fails on the text `@tauri-apps/` in a literal (an import, an export or a
// dynamic import) of each other file of `src/` that is not a test.

import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, test } from "vitest";
import { appSources, scanSource } from "./sourceScan";
import { transport } from "./transport";

/** The two files that may import Tauri. */
const ALLOWED = new Set(["src/core/transport.ts", "src/phone/core/transport.ts"]);

const TAURI = /@tauri-apps\//;

const FILES = import.meta.glob<string>(["/src/**/*.{ts,tsx}"], {
  query: "?raw",
  import: "default",
  eager: true,
});

/** Each literal text that names a Tauri package in `source`, as `line: text`. */
function tauriImports(source: string, jsx: boolean): string[] {
  return scanSource(source, jsx)
    .literals.filter((literal) => TAURI.test(literal.text))
    .map((literal) => `${literal.line}: ${literal.text}`);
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
    ].join("\n");
    expect(tauriImports(source, false)).toEqual([
      "1: @tauri-apps/api/core",
      "3: @tauri-apps/api/event",
      "4: @tauri-apps/api/window",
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
      expect(scanSource(text, path.endsWith(".tsx")).complete, path).toBe(true);
      if (ALLOWED.has(path)) {
        continue;
      }
      for (const item of tauriImports(text, path.endsWith(".tsx"))) {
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
