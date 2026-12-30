import { describe, expect, test } from "vitest";
import exportPage from "../../site/guide/templates-export-delete.md?raw";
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
  test("the UI, the core and the documentation site have the same text", () => {
    expect(rustWarning(exportModule)).toBe(EXPORT_WARNING);
    expect(exportPage.replace(/\s+/g, " ")).toContain(EXPORT_WARNING);
  });

  // docs/design-m5.md, section 12.1: the export is the view of the human.
  test("the text names the prompts and what some agents could not read", () => {
    expect(EXPORT_WARNING).toContain("the prompt of each agent");
    expect(EXPORT_WARNING).toContain("each message and the reason of each gate decision");
    expect(EXPORT_WARNING).toContain("other agents could not read");
  });
});
