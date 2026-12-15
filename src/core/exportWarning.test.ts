import { describe, expect, test } from "vitest";
import readme from "../../README.md?raw";
import exportModule from "../../src-tauri/src/export/mod.rs?raw";
import { EXPORT_WARNING } from "./exportWarning";

/** The text of the Rust constant, with each `\` line continuation joined. */
function rustWarning(source: string): string {
  const match = /pub const EXPORT_WARNING: &str = "((?:[^"\\]|\\.)*)";/s.exec(source);
  const text = match?.[1];
  if (text === undefined) {
    throw new Error("EXPORT_WARNING is not in src-tauri/src/export/mod.rs");
  }
  return text.replace(/\\\n\s*/g, "");
}

describe("the export warning (docs/design-m4.md, section 8.2)", () => {
  test("the UI, the core and the README have the same text", () => {
    expect(rustWarning(exportModule)).toBe(EXPORT_WARNING);
    expect(readme.replace(/\s+/g, " ")).toContain(EXPORT_WARNING);
  });
});
