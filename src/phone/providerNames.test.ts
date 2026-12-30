// No provider name in the code of `src/phone/` (docs/design-phone-issues.md,
// the common rules). The text of a provider comes from the catalog through
// the core. The same rule and scanner as `src/core/providerNames.test.ts`.

import { expect, test } from "vitest";
import { appSources, scanSource } from "../core/sourceScan";

const PROVIDER_NAME = /claude|codex/i;

const FILES = import.meta.glob<string>(["/src/phone/**/*.{ts,tsx,css}"], {
  query: "?raw",
  import: "default",
  eager: true,
});

test("no file of src/phone/ has a provider name", () => {
  const sources = appSources(FILES, "/src/");
  expect([...sources.keys()]).toContain("src/phone/dev/fakeData.ts");
  for (const [path, text] of sources) {
    if (path.endsWith(".css")) {
      // CSS has no code names: each match counts.
      expect(PROVIDER_NAME.test(text), path).toBe(false);
      continue;
    }
    const scanned = scanSource(text, path.endsWith(".tsx"));
    expect(scanned.complete, path).toBe(true);
    const found = scanned.literals.filter((literal) => PROVIDER_NAME.test(literal.text));
    expect(found, path).toEqual([]);
  }
});
