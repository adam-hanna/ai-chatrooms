// The list of exchanged modules (docs/design-phone.md, section 4.3) against
// the files: each module of the list exists, each phone module has the path of
// its desktop module under `src/phone/` and exports the same names, and no
// file of `src/phone/` has the path of a desktop module that the list does not
// name. The list has the modules of the table of design 4.3, read from the
// design itself.

import { describe, expect, test } from "vitest";
import type * as DesktopBoot from "../boot";
import type * as DesktopPlatform from "../core/platform";
import type * as DesktopTransport from "../core/transport";
import type * as DesktopRemoteEntry from "../features/remote/entry";
import type * as PhoneBoot from "./boot";
import type * as PhonePlatform from "./core/platform";
import type * as PhoneTransport from "./core/transport";
import type * as BrowserTransport from "./dev/transport";
import type * as PhoneRemoteEntry from "./features/remote/entry";
import {
  exchangedModules,
  forbiddenModulesIn,
  PHONE_BROWSER_MODE,
  PHONE_BROWSER_MODULES,
  PHONE_MODE,
  PHONE_MODULES,
} from "./modules";

/** True when two types are the same. `pnpm typecheck` checks the values below. */
type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;

/** Each exchanged module has the exported values of its desktop module, with the same types. */
const SAME_TYPES: true[] = [
  true satisfies Same<typeof PhoneBoot, typeof DesktopBoot>,
  true satisfies Same<typeof PhonePlatform, typeof DesktopPlatform>,
  true satisfies Same<typeof PhoneTransport, typeof DesktopTransport>,
  true satisfies Same<typeof BrowserTransport, typeof DesktopTransport>,
  true satisfies Same<typeof PhoneRemoteEntry, typeof DesktopRemoteEntry>,
];

const DESIGN = import.meta.glob<string>("/docs/design-phone.md", {
  query: "?raw",
  import: "default",
  eager: true,
});

/** Each module of `src/`, by its path from the root of the repository, with its loader. */
const MODULES = Object.fromEntries(
  Object.entries(import.meta.glob(["/src/**/*.{ts,tsx}", "!/src/**/*.test.{ts,tsx}"])).map(
    ([path, load]) => [path.slice(1), load],
  ),
);

/** The first column of the table of the modules in section 4.3 of the design. */
function designTable(): string[] {
  const design = DESIGN["/docs/design-phone.md"] ?? "";
  const section = design.slice(design.indexOf("### 4.3"), design.indexOf("## 5."));
  return [...section.matchAll(/^\| `(src\/[^`]+)` \|/gm)].map((match) => match[1] ?? "").sort();
}

async function exportedNames(path: string): Promise<string[]> {
  const load = MODULES[path];
  if (load === undefined) {
    throw new Error(`no module ${path}`);
  }
  const module = (await load()) as Record<string, unknown>;
  return Object.keys(module).sort();
}

describe("the exchanged modules", () => {
  test("the list has the modules of the design, and each file exists", () => {
    const table = designTable();
    expect(table.length).toBeGreaterThan(0);
    expect(Object.keys(PHONE_MODULES).sort()).toEqual(table);
    for (const [desktop, phone] of Object.entries({ ...PHONE_MODULES, ...PHONE_BROWSER_MODULES })) {
      expect(MODULES[desktop], desktop).toBeDefined();
      expect(MODULES[phone], phone).toBeDefined();
    }
    for (const desktop of Object.keys(PHONE_BROWSER_MODULES)) {
      // The browser replaces a phone module. It adds none.
      expect(PHONE_MODULES[desktop], desktop).toBeDefined();
    }
  });

  test("a phone module has the path of its desktop module under src/phone/", () => {
    for (const [desktop, phone] of Object.entries(PHONE_MODULES)) {
      expect(phone).toBe(desktop.replace(/^src\//, "src/phone/"));
    }
  });

  test("no file of src/phone/ has the path of a desktop module that the list does not name", () => {
    const listed = new Set(Object.values(PHONE_MODULES));
    for (const path of Object.keys(MODULES)) {
      if (!path.startsWith("src/phone/")) {
        continue;
      }
      const desktop = path.replace(/^src\/phone\//, "src/");
      if (MODULES[desktop] !== undefined) {
        expect(listed.has(path), path).toBe(true);
      }
    }
  });

  test("each exchanged module exports the names of its desktop module", async () => {
    for (const [desktop, phone] of Object.entries({ ...PHONE_MODULES, ...PHONE_BROWSER_MODULES })) {
      const names = await exportedNames(desktop);
      expect(names.length, desktop).toBeGreaterThan(0);
      expect(await exportedNames(phone), phone).toEqual(names);
    }
    for (const phone of Object.values(PHONE_MODULES)) {
      // A phone module that is only in the browser list must still exist for the phone app.
      expect(MODULES[phone], phone).toBeDefined();
    }
  });

  test("each Vite mode gets its list; the desktop and the tests get none", () => {
    expect(exchangedModules(PHONE_MODE)).toEqual(PHONE_MODULES);
    expect(exchangedModules(PHONE_BROWSER_MODE)).toEqual({
      ...PHONE_MODULES,
      "src/core/transport.ts": "src/phone/dev/transport.ts",
    });
    expect(exchangedModules("production")).toEqual({});
    expect(exchangedModules("development")).toEqual({});
    expect(exchangedModules("test")).toEqual({});
  });

  test("each exchanged module has the types of its desktop module", () => {
    expect(SAME_TYPES).toHaveLength(5);
  });

  test("the output check of the desktop refuses each module of src/phone/", () => {
    const ids = [
      "src/main.tsx",
      "src/phone/boot.tsx",
      "src\\phone\\dev\\fakeData.ts",
      "src/Phone/dev/fakeData.ts",
      "src/features/phone/x.ts",
      "node_modules/react/index.js",
      "src/phonebook.ts",
    ];
    for (const mode of ["production", "development"]) {
      expect(forbiddenModulesIn(ids, mode), mode).toEqual([
        "src/phone/boot.tsx",
        "src\\phone\\dev\\fakeData.ts",
        "src/Phone/dev/fakeData.ts",
      ]);
    }
  });

  test("the output check of a phone build refuses each desktop module of its list", () => {
    const ids = [
      "src/main.tsx",
      "src/App.tsx",
      "src/phone/boot.tsx",
      "src/phone/core/transport.ts",
      "src/core/commands.ts",
      ...Object.keys(PHONE_MODULES),
      "src\\Core\\Transport.ts",
    ];
    const desktop = [...Object.keys(PHONE_MODULES), "src\\Core\\Transport.ts"];
    expect(forbiddenModulesIn(ids, PHONE_MODE)).toEqual(desktop);
    expect(forbiddenModulesIn(ids, PHONE_BROWSER_MODE)).toEqual(desktop);
  });

  test("the output check of the phone build refuses the fake core; the browser build has it", () => {
    const ids = ["src/phone/dev/transport.ts", "src/phone/dev/fakeData.ts", "src/phone/boot.tsx"];
    expect(forbiddenModulesIn(ids, PHONE_MODE)).toEqual([
      "src/phone/dev/transport.ts",
      "src/phone/dev/fakeData.ts",
    ]);
    expect(forbiddenModulesIn(ids, PHONE_BROWSER_MODE)).toEqual([]);
  });
});
