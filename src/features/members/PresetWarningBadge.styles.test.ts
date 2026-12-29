// @vitest-environment node
// The layout of the safety badge comes from CSS, and jsdom applies no CSS. So
// this test reads the CSS and the component as text (issue #137, from the
// review of PR #134). Vitest gives an empty text for a CSS import, so
// `test.css.include` in vite.config.ts names this CSS file.

import { expect, test } from "vitest";
import css from "./PresetWarningBadge.css?raw";
import component from "./PresetWarningBadge.tsx?raw";

test("the CSS is read as text (test.css.include in vite.config.ts)", () => {
  expect(css).toContain(".badge.member-warning");
});

/** Each rule of the CSS: its selectors and its declarations by property. */
function rules(text: string): { selectors: string[]; body: Map<string, string> }[] {
  const plain = text.replace(/\/\*[\s\S]*?\*\//g, "");
  return [...plain.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((match) => ({
    selectors: (match[1] ?? "").split(",").map((selector) => selector.trim()),
    body: new Map(
      (match[2] ?? "")
        .split(";")
        .map((line) => line.trim())
        .filter((line) => line.length > 0)
        .map((line) => {
          const colon = line.indexOf(":");
          return [line.slice(0, colon).trim(), line.slice(colon + 1).trim()] as const;
        }),
    ),
  }));
}

function rule(selector: string): Map<string, string> {
  const found = rules(css).find((item) => item.selectors.includes(selector));
  if (found === undefined) {
    throw new Error(`PresetWarningBadge.css has no rule for ${selector}`);
  }
  return found.body;
}

test("the component imports its CSS, so each place that shows the badge has the rules", () => {
  expect(component).toMatch(/^import "\.\/PresetWarningBadge\.css";$/m);
});

test("each selector has two classes or more, so it wins over .badge of src/styles.css in each order", () => {
  const all = rules(css).flatMap((item) => item.selectors);
  expect(all.length).toBeGreaterThan(0);
  for (const selector of all) {
    expect(selector.match(/\.[\w-]+/g)?.length ?? 0, selector).toBeGreaterThanOrEqual(2);
  }
});

test("the badge has its icon and text in one line and never shrinks", () => {
  const badge = rule(".badge.member-warning");
  expect(badge.get("display")).toBe("inline-flex");
  expect(badge.get("flex")).toBe("none");
  expect(badge.get("white-space")).toBe("nowrap");
  expect(rule(".member-warning .member-warning-icon").get("flex")).toBe("none");
});

test("the text for a screen reader is hidden on the screen only", () => {
  const name = rule(".member-warning .member-warning-name");
  expect(name.get("position")).toBe("absolute");
  expect(name.get("clip-path")).toBe("inset(50%)");
  expect(name.get("width")).toBe("1px");
  expect(name.get("height")).toBe("1px");
  expect(name.get("overflow")).toBe("hidden");
  // Not `display: none` or `visibility: hidden`: a screen reader must read it.
  expect(name.has("display")).toBe(false);
  expect(name.has("visibility")).toBe(false);
});

/** The class names of each `className` of the component: a string, or a template with no `${…}` part. */
function classNames(text: string): string[][] {
  return [...text.matchAll(/className=(?:"([^"]*)"|\{`([^`]*)`\})/g)].map((match) =>
    (match[1] ?? match[2] ?? "")
      .split(/\s+/)
      .filter((name) => name.length > 0 && !name.includes("${")),
  );
}

test("each class of each selector is a whole class name of the component (review of PR #146, P2-3)", () => {
  const all = classNames(component);
  // The root element of the badge: the class list with the `${…}` of the warning.
  const root = all.find((list) => list.includes("member-warning")) ?? [];
  expect(root).toContain("badge");
  const every = new Set(all.flat());
  for (const selector of rules(css).flatMap((item) => item.selectors)) {
    const [first = "", ...rest] = selector.split(/\s+/);
    // The first part of each selector is the root element of the badge.
    for (const name of first.match(/[\w-]+(?=\.|$)/g) ?? []) {
      expect(root, `${name} of ${selector}`).toContain(name);
    }
    // A later part is an element in it.
    for (const part of rest) {
      for (const name of part.match(/[\w-]+(?=\.|$)/g) ?? []) {
        expect(every.has(name), `${name} of ${selector}`).toBe(true);
      }
    }
  }
});
