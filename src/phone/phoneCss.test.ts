// Each rule of the narrow layout starts with `[data-form="phone"]`, never
// with a width (docs/design-phone.md, section 14.1). So a rule for the phone
// cannot change the desktop layout. This test reads each `*.phone.css` file of
// `src/`. A group rule (`@media`, `@supports`, `@container`, `@layer`) is
// read inside. Each other at-rule fails, because it can apply outside the
// phone form.

import { describe, expect, test } from "vitest";

const SCOPE = '[data-form="phone"]';

const GROUP_RULES = /^@(media|supports|container|layer)\b/;

const FILES = import.meta.glob<string>(["/src/**/*.phone.css"], {
  query: "?raw",
  import: "default",
  eager: true,
});

/** Splits a selector list at each top-level comma. */
function selectors(prelude: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let quote: string | null = null;
  let start = 0;
  for (let index = 0; index < prelude.length; index += 1) {
    const char = prelude[index];
    if (quote !== null) {
      if (char === "\\") {
        index += 1;
      } else if (char === quote) {
        quote = null;
      }
    } else if (char === '"' || char === "'") {
      quote = char;
    } else if (char === "(" || char === "[") {
      depth += 1;
    } else if (char === ")" || char === "]") {
      depth -= 1;
    } else if (char === "," && depth === 0) {
      parts.push(prelude.slice(start, index));
      start = index + 1;
    }
  }
  parts.push(prelude.slice(start));
  return parts.map((part) => part.trim().replace(/\s+/g, " "));
}

/** The index of the `}` that closes the block that starts after `open`. */
function blockEnd(css: string, open: number): number {
  let depth = 1;
  let quote: string | null = null;
  for (let index = open + 1; index < css.length; index += 1) {
    const char = css[index];
    if (quote !== null) {
      if (char === "\\") {
        index += 1;
      } else if (char === quote) {
        quote = null;
      }
    } else if (char === '"' || char === "'") {
      quote = char;
    } else if (char === "{") {
      depth += 1;
    } else if (char === "}") {
      depth -= 1;
      if (depth === 0) {
        return index;
      }
    }
  }
  return css.length;
}

/**
 * `css` with each comment replaced by a space. A `/*` in a quoted string is
 * text, not the start of a comment, so the scan reads the quotes too.
 */
function withoutComments(css: string): string {
  let out = "";
  let quote: string | null = null;
  for (let index = 0; index < css.length; index += 1) {
    const char = css[index] ?? "";
    if (quote !== null) {
      out += char;
      if (char === "\\") {
        out += css[index + 1] ?? "";
        index += 1;
      } else if (char === quote) {
        quote = null;
      }
    } else if (char === '"' || char === "'") {
      quote = char;
      out += char;
    } else if (char === "/" && css[index + 1] === "*") {
      const end = css.indexOf("*/", index + 2);
      index = end === -1 ? css.length : end + 1;
      out += " ";
    } else {
      out += char;
    }
  }
  return out;
}

/** Each selector or at-rule of `css` that is not in the phone form. */
function rulesOutsideThePhone(css: string): string[] {
  const text = withoutComments(css);
  const found: string[] = [];
  let index = 0;
  while (index < text.length) {
    const open = text.indexOf("{", index);
    const semicolon = text.indexOf(";", index);
    if (semicolon !== -1 && (open === -1 || semicolon < open)) {
      // A statement at-rule such as `@import` or `@charset`.
      const statement = text.slice(index, semicolon).trim();
      if (statement !== "") {
        found.push(statement);
      }
      index = semicolon + 1;
      continue;
    }
    if (open === -1) {
      const rest = text.slice(index).trim();
      if (rest !== "") {
        found.push(rest);
      }
      break;
    }
    const prelude = text.slice(index, open).trim();
    const end = blockEnd(text, open);
    if (prelude.startsWith("@")) {
      if (GROUP_RULES.test(prelude)) {
        found.push(...rulesOutsideThePhone(text.slice(open + 1, end)));
      } else {
        found.push(prelude.replace(/\s+/g, " "));
      }
    } else {
      for (const selector of selectors(prelude)) {
        if (!selector.startsWith(SCOPE)) {
          found.push(selector);
        }
      }
    }
    index = end + 1;
  }
  return found;
}

describe("the phone CSS", () => {
  test("the check finds each rule that does not start with the phone form", () => {
    const css = [
      "/* .comment { color: red } */",
      '[data-form="phone"] .a, [data-form="phone"] .b:is(.c, .d) { color: red; }',
      '.e, [data-form="phone"] .f { color: red; }',
      "@media (max-width: 600px) {",
      '  [data-form="phone"] .g { content: "}"; }',
      "  .h { color: red; }",
      "}",
      "html .i { color: red; }",
      '[data-form="desktop"] .j { color: red; }',
      "@font-face { font-family: X; }",
      "@keyframes spin { from { opacity: 0; } }",
      '@import "x.css";',
      '[data-form="phone"] .k::before { content: "/*"; }',
      ".sidebar { display: none; }",
      "/* end */",
    ].join("\n");
    expect(rulesOutsideThePhone(css)).toEqual([
      ".e",
      ".h",
      "html .i",
      '[data-form="desktop"] .j',
      "@font-face",
      "@keyframes spin",
      '@import "x.css"',
      ".sidebar",
    ]);
  });

  test("each rule of each *.phone.css file starts with the phone form", () => {
    const paths = Object.keys(FILES);
    expect(paths).toContain("/src/phone/phone.phone.css");
    for (const [path, css] of Object.entries(FILES)) {
      expect(css.length, path).toBeGreaterThan(0);
      expect(rulesOutsideThePhone(css), path).toEqual([]);
    }
  });
});
