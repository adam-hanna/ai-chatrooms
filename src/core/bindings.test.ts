// Checks of the TypeScript bindings that need no Rust build. They read the Rust
// sources as text. CI also writes the bindings again and compares them
// (`pnpm bindings:check`).

import { expect, test } from "vitest";

const rustSources = import.meta.glob<string>("../../src-tauri/src/**/*.rs", {
  query: "?raw",
  import: "default",
  eager: true,
});
const bindingFiles = Object.keys(import.meta.glob("../bindings/**/*.ts")).map((path) =>
  path.replace("../bindings/", ""),
);

// `#[cfg_attr(test, derive(ts_rs::TS), ...)]`, other attributes, then the item.
const TS_ITEM =
  /#\[cfg_attr\(test,\s*derive\(ts_rs::TS\)([^\]]*)\]\s*((?:#\[[^\]]*\]\s*)*)pub\s+(?:struct|enum)\s+(\w+)/g;

type TsItem = { file: string; name: string; exported: boolean; attributes: string };

function tsItems(): TsItem[] {
  const items: TsItem[] = [];
  for (const [file, source] of Object.entries(rustSources)) {
    for (const match of source.matchAll(TS_ITEM)) {
      const [, cfgRest = "", otherAttributes = "", rustName = ""] = match;
      const attributes = `${cfgRest} ${otherAttributes}`;
      const rename = /ts\([^)]*rename\s*=\s*"([^"]+)"/.exec(attributes)?.[1];
      items.push({
        file,
        name: rename ?? rustName,
        exported: /ts\(\s*export\b/.test(cfgRest),
        attributes,
      });
    }
  }
  return items;
}

test("the Rust sources have types with TypeScript bindings", () => {
  expect(tsItems().length).toBeGreaterThan(0);
});

test("each TypeScript type has ts(export) and no export_to", () => {
  for (const item of tsItems()) {
    expect(item.exported, `${item.name} in ${item.file} needs ts(export)`).toBe(true);
    expect(item.attributes, `${item.name} in ${item.file}: do not use export_to`).not.toMatch(
      /export_to/,
    );
  }
});

test("each exported type name is unique in the crate", () => {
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
