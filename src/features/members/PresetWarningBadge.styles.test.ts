// @vitest-environment node
/// <reference types="node" />
// The layout of the safety badge comes from CSS, and jsdom applies no CSS.
// Vitest also gives an empty text for a CSS import (also with `?raw`), so this
// test reads the CSS file from the disk, and the component as text
// (issue #137, from the review of PR #134).

import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import component from "./PresetWarningBadge.tsx?raw";

const css = readFileSync(new URL("./PresetWarningBadge.css", import.meta.url), "utf8");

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

test("the classes of the component are the classes of the CSS", () => {
  for (const name of ["badge", "member-warning", "member-warning-icon", "member-warning-name"]) {
    expect(component).toContain(name);
  }
});
