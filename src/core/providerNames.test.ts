// Provider names stay out of the UI code of `src/features/` and `src/state/`
// (docs/design-m4.md, section 5.5; issue #314). The text of a provider comes
// from the catalog through the core. This test fails on the text "claude" or
// "codex" (any case) in a string literal, a template literal, a JSX attribute
// string or JSX text of a file that is not a test. Comments and names in the
// code (for example `CLAUDE_SETTINGS_HELP`) do not count.

import { describe, expect, test } from "vitest";
import { appSources, scanSource } from "./sourceScan";

/**
 * The files that may have provider text. Issue #329 moved the last texts to
 * the catalog, so the list is empty. Do not add a file: give the text from
 * the catalog (`ProviderStatus.texts`).
 */
const ALLOWED = new Set<string>([]);

const PROVIDER_NAME = /claude|codex/i;

const FILES = import.meta.glob<string>(["../features/**/*.{ts,tsx}", "../state/**/*.{ts,tsx}"], {
  query: "?raw",
  import: "default",
  eager: true,
});

/** Each literal text with a provider name in `source`, as `line: text`. */
function providerTexts(source: string, jsx: boolean): string[] {
  return scanSource(source, jsx)
    .literals.filter((literal) => PROVIDER_NAME.test(literal.text))
    .map((literal) => `${literal.line}: ${literal.text.trim()}`);
}

describe("provider names in the UI", () => {
  test("the scanner finds the text in literals and JSX, and not in comments or names", () => {
    const source = [
      "// Claude in a comment",
      "/* Codex in a block comment */",
      "const CLAUDE_HELP = HELP;",
      'const a = "claude";',
      "const b = 'Codex';",
      // A template literal with a placeholder.
      "const c = `use $" + "{CODEX_NAME} or Claude`;",
      "const d = /claude/i;",
      "const e = useState<Claude>(x);",
      "function F() {",
      "  return (",
      '    <p title="CODEX">',
      "      Ask Claude {/* claude in a JSX comment */}",
      "      <b>{CLAUDE_HELP}</b>",
      "    </p>",
      "  );",
      "}",
    ].join("\n");
    expect(providerTexts(source, true)).toEqual([
      "4: claude",
      "5: Codex",
      "6: or Claude",
      "11: CODEX",
      "12: Ask Claude",
    ]);
    expect(providerTexts("const x = 1 < 2 && 'codex';", false)).toEqual(["1: codex"]);
  });

  test("the scanner reads each file of the UI", () => {
    const sources = appSources(FILES, "../");
    expect(sources.size).toBeGreaterThan(20);
    expect([...sources.keys()]).toContain("src/state/reducer.ts");
    for (const [path, text] of sources) {
      // A file that the scanner does not understand could hide a text.
      expect(scanSource(text, path.endsWith(".tsx")).complete, path).toBe(true);
    }
    for (const path of ALLOWED) {
      // An allowed file that no longer exists or has no provider text goes from the list.
      const text = sources.get(path);
      expect(text, path).toBeDefined();
      expect(providerTexts(text ?? "", path.endsWith(".tsx")), path).not.toEqual([]);
    }
  });

  test("no file of src/features/ and src/state/ has a provider name in its text", () => {
    const found: string[] = [];
    for (const [path, text] of appSources(FILES, "../")) {
      if (ALLOWED.has(path)) {
        continue;
      }
      for (const item of providerTexts(text, path.endsWith(".tsx"))) {
        found.push(`${path}:${item}`);
      }
    }
    expect(found).toEqual([]);
  });
});
