// @vitest-environment node
// The CSS rule of the view "Agents" (owner decision of 28 December 2026,
// #489): no rule hides, clips or cuts a text, and each space of a text stays
// (docs/design-agent-view.md, section 4.3).
//
// jsdom applies no CSS, so this test reads the file as text (`?raw`). It
// checks each rule of agentView.css, also a new one.

import { describe, expect, test } from "vitest";

const CSS = import.meta.glob<string>(
  ["/src/features/agentView/agentView.css", "/src/features/room/room.css"],
  { query: "?raw", import: "default", eager: true },
);

type Rule = { selectors: string[]; body: Map<string, string> };

function rulesOf(path: string): Rule[] {
  const text = CSS[path]?.replace(/\/\*[\s\S]*?\*\//g, "");
  if (text === undefined) throw new Error(`no CSS file ${path}`);
  return [...text.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((match) => ({
    selectors: (match[1] ?? "").split(",").map((selector) => selector.trim()),
    body: new Map(
      (match[2] ?? "").split(";").flatMap((line) => {
        const colon = line.indexOf(":");
        return colon < 0
          ? []
          : [[line.slice(0, colon).trim(), line.slice(colon + 1).trim()] as const];
      }),
    ),
  }));
}

/** What `property` is for `selector`: the last rule of the file with this selector. */
function lastValue(rules: Rule[], selector: string, property: string): string | undefined {
  return rules
    .filter((rule) => rule.selectors.includes(selector))
    .map((rule) => rule.body.get(property))
    .filter((value) => value !== undefined)
    .at(-1);
}

/** The words for a screen reader, which no eye sees. */
const HIDDEN_TEXT = ".agent-sr-only";

/** The properties that can hide a part of a text, with the values that do not. */
const CUTS: [property: RegExp, permitted: RegExp][] = [
  [/^overflow(-x|-y|-block|-inline)?$/, /^(auto|scroll|visible)( (auto|scroll|visible))?$/],
  [/^(max-)?(height|block-size)$/, /^(auto|none|100%)$/],
  [/^text-overflow$/, /^$/],
  [/line-clamp$/, /^(none|unset)$/],
  [/^clip(-path)?$/, /^(auto|none)$/],
  [/^display$/, /^(?!none)/],
  [/^visibility$/, /^visible$/],
];

const VIEW = rulesOf("/src/features/agentView/agentView.css");

describe("agentView.css", () => {
  test("no rule hides, clips or cuts a text", () => {
    expect(VIEW.length).toBeGreaterThan(40);
    const found = VIEW.filter((rule) => !rule.selectors.includes(HIDDEN_TEXT)).flatMap((rule) =>
      [...rule.body].flatMap(([property, value]) =>
        CUTS.some(([name, permitted]) => name.test(property) && !permitted.test(value))
          ? [`${rule.selectors.join(", ")} { ${property}: ${value} }`]
          : [],
      ),
    );
    expect(found).toEqual([]);
  });

  test("each text of an agent or a tool keeps its spaces and its line breaks, and wraps", () => {
    expect(lastValue(VIEW, ".agent-untrusted", "white-space")).toBe("pre-wrap");
    expect(lastValue(VIEW, ".agent-untrusted", "overflow-wrap")).toBe("anywhere");
    // No other rule of the view takes the spaces away.
    const others = VIEW.filter((rule) => !rule.selectors.includes(HIDDEN_TEXT))
      .map((rule) => rule.body.get("white-space"))
      .filter((value) => value !== undefined && value !== "pre-wrap");
    expect(others).toEqual([]);
  });
});

test("the view that does not show keeps its layout, and thus its scroll position", () => {
  const room = rulesOf("/src/features/room/room.css");
  expect(lastValue(room, ".room-view[hidden]", "display")).toBe("flex");
  expect(lastValue(room, ".room-view[hidden]", "visibility")).toBe("hidden");
});
