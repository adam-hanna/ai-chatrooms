// The list of exchanged modules (docs/design-phone.md, section 4.3) against
// the files: each module of the list exists, each phone module has the path of
// its desktop module under `src/phone/` and exports the same names, and no
// file of `src/phone/` has the path of a desktop module that the list does not
// name.

import { describe, expect, test } from "vitest";
import {
  exchangedModules,
  PHONE_BROWSER_MODE,
  PHONE_BROWSER_MODULES,
  PHONE_MODE,
  PHONE_MODULES,
  phoneModulesIn,
} from "./modules";

/** Each module of `src/`, by its path from the root of the repository, with its loader. */
const MODULES = Object.fromEntries(
  Object.entries(import.meta.glob(["/src/**/*.{ts,tsx}", "!/src/**/*.test.{ts,tsx}"])).map(
    ([path, load]) => [path.slice(1), load],
  ),
);

/** The four modules of the table of design 4.3. */
const DESIGN_TABLE = [
  "src/boot.tsx",
  "src/core/platform.ts",
  "src/core/transport.ts",
  "src/features/remote/entry.tsx",
];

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
    expect(Object.keys(PHONE_MODULES).sort()).toEqual(DESIGN_TABLE);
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

  test("the check of the desktop output finds each module of src/phone/", () => {
    expect(
      phoneModulesIn([
        "src/main.tsx",
        "src/phone/boot.tsx",
        "src\\phone\\dev\\fakeData.ts",
        "src/features/phone/x.ts",
        "node_modules/react/index.js",
        "src/phonebook.ts",
      ]),
    ).toEqual(["src/phone/boot.tsx", "src\\phone\\dev\\fakeData.ts"]);
  });
});
