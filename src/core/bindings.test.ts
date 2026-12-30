// Checks of the TypeScript bindings that need no Rust build. They read the Rust
// sources of both crates of the workspace as text: the core (`src-tauri/src/`)
// and the shared crate of remote access (`src-tauri/remote/src/`,
// docs/design-phone.md, section 4.1). Both write into src/bindings/, so a
// type name is unique over both. CI also writes the bindings again and
// compares them (`pnpm check:ci`).
//
// The tests find a type with a binding in this form:
//
//   #[cfg_attr(test, derive(ts_rs::TS), ts(export))]   <- one attribute
//   #[serde(...)]                                      <- other attributes, comments
//   pub struct Name { ... }                            <- `pub` or `pub(crate)`, struct or enum
//
// The file name is `ts(rename = "...")`, else the type-level
// `serde(rename = "...")`, else the Rust name. A test fails when a source has
// `ts_rs::TS` in another form, so that the other tests cannot miss a type.

import { expect, test } from "vitest";

const rawRustSources = import.meta.glob<string>(
  ["../../src-tauri/src/**/*.rs", "../../src-tauri/remote/src/**/*.rs"],
  {
    query: "?raw",
    import: "default",
    eager: true,
  },
);
// Remove each line comment, so that an example in a doc comment is not read as code.
const rustSources = Object.fromEntries(
  Object.entries(rawRustSources).map(([file, source]) => [
    file,
    source.replace(/^\s*\/\/.*$/gm, ""),
  ]),
);
const bindingFiles = Object.keys(import.meta.glob("../bindings/**/*.ts")).map((path) =>
  path.replace("../bindings/", ""),
);

const TS_ITEM =
  /#\[cfg_attr\(test,([^\]]*ts_rs::TS[^\]]*)\]((?:\s*#\[[^\]]*\])*)\s*pub(?:\([^)]*\))?\s+(?:struct|enum)\s+(\w+)/g;

type TsItem = { file: string; name: string; exported: boolean; attributes: string };

function nameFrom(attributes: string, rustName: string): string {
  const tsRename = /ts\([^)]*\brename\s*=\s*"([^"]+)"/.exec(attributes)?.[1];
  // `\brename\s*=` does not match `rename_all`, which renames only the fields.
  const serdeRename = /serde\([^)]*\brename\s*=\s*"([^"]+)"/.exec(attributes)?.[1];
  return tsRename ?? serdeRename ?? rustName;
}

function tsItems(): TsItem[] {
  const items: TsItem[] = [];
  for (const [file, source] of Object.entries(rustSources)) {
    for (const match of source.matchAll(TS_ITEM)) {
      const [, cfgBody = "", otherAttributes = "", rustName = ""] = match;
      const attributes = `${cfgBody} ${otherAttributes}`;
      items.push({
        file,
        name: nameFrom(attributes, rustName),
        exported: /ts\(\s*export\b/.test(cfgBody),
        attributes,
      });
    }
  }
  return items;
}

// `TS`, `ts_rs::TS` or `::ts_rs::TS` as one entry of a derive list. A bare
// `TS` is the derive of a file with `use ts_rs::TS;`.
const TS_DERIVE_ENTRY = /(?:^|[\s,])(?:(?:::\s*)?ts_rs\s*::\s*)?TS(?=[\s,]|$)/;

/** The count of ts_rs::TS derives in one source, in any form. */
function tsDerivesIn(source: string): number {
  return [...source.matchAll(/derive\(([^)]*)\)/g)].filter((match) =>
    TS_DERIVE_ENTRY.test(match[1] ?? ""),
  ).length;
}

function tsDeriveCount(): number {
  let count = 0;
  for (const source of Object.values(rustSources)) {
    count += tsDerivesIn(source);
  }
  return count;
}

test("the Rust sources have types with TypeScript bindings", () => {
  expect(tsItems().length).toBeGreaterThan(0);
});

test("both crates of the workspace have types with TypeScript bindings", () => {
  const files = new Set(tsItems().map((item) => item.file.split("/src/")[0]));
  expect([...files].sort()).toEqual(["../../src-tauri", "../../src-tauri/remote"]);
});

test("the derive count finds each form of a ts_rs::TS derive", () => {
  const derives = [
    "#[cfg_attr(test, derive(ts_rs::TS), ts(export))]",
    "#[derive(Debug, ts_rs::TS)]",
    "use ts_rs::TS;\n#[derive(Debug, TS)]",
    "use ts_rs::TS;\n#[cfg_attr(test, derive(TS))]",
    "#[derive(TS, Clone)]",
    // Issue #190: a path from the crate root.
    "#[derive(Debug, ::ts_rs::TS)]",
    "#[cfg_attr(test, derive(:: ts_rs :: TS), ts(export))]",
  ];
  for (const source of derives) {
    expect(tsDerivesIn(source), source).toBe(1);
  }
  const others = [
    "#[derive(Debug, Serialize)]",
    "#[derive(TSX)]",
    "#[derive(MyTS)]",
    "#[derive(other::TS)]",
  ];
  for (const source of others) {
    expect(tsDerivesIn(source), source).toBe(0);
  }
});

test("each ts_rs::TS derive is in the form that these tests read", () => {
  expect(
    tsItems().length,
    "a type derives ts_rs::TS in another form: see the header of src/core/bindings.test.ts",
  ).toBe(tsDeriveCount());
});

test("each TypeScript type has ts(export) and no export_to", () => {
  for (const item of tsItems()) {
    expect(item.exported, `${item.name} in ${item.file} needs ts(export)`).toBe(true);
    expect(item.attributes, `${item.name} in ${item.file}: do not use export_to`).not.toMatch(
      /export_to/,
    );
  }
});

test("each exported type name is unique over both crates", () => {
  // Two types with one name write one file, and the last writer wins.
  const names = tsItems().map((item) => item.name);
  const duplicates = names.filter((name, index) => names.indexOf(name) !== index);
  expect(duplicates, "rename one of them, or use ts(rename)").toEqual([]);
});

test("src/bindings/ holds exactly one file for each exported type", () => {
  const expected = tsItems()
    .map((item) => `${item.name}.ts`)
    .sort();
  expect(
    [...bindingFiles].sort(),
    "run `pnpm --dir <worktree> bindings` and commit src/bindings/",
  ).toEqual(expected);
});
