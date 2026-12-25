// The colours of the agent window (review P1-1 of PR #470).
//
// The window is dark in both appearances of the OS. The shared classes of
// src/styles.css (button, notice-error, field-error, the focus ring) take
// their colours from the --color-* variables, which follow the appearance.
// So `.agent-window` sets each variable to its dark value. This test reads
// the CSS as text (`?raw`): jsdom applies no CSS. It checks that each
// variable that styles.css sets for an appearance has its dark value in
// `.agent-window`, and it computes the WCAG contrast of each pair of colours
// that the window shows. A new variable or a new colour of the window thus
// needs a line here.

import { describe, expect, test } from "vitest";

const CSS = import.meta.glob<string>(["/src/styles.css", "/src/features/agentWindow/*.css"], {
  query: "?raw",
  import: "default",
  eager: true,
});

function file(path: string): string {
  const text = CSS[path];
  if (text === undefined) throw new Error(`no CSS file ${path}`);
  return text;
}

/** The custom properties of the first block that `start` opens. */
function variables(text: string, start: RegExp): Map<string, string> {
  const match = start.exec(text);
  if (match === null) throw new Error(`no block ${start}`);
  const from = match.index + match[0].length;
  const end = text.indexOf("}", from);
  const block = text.slice(from, end);
  const found = new Map<string, string>();
  for (const item of block.matchAll(/(--[\w-]+):\s*([^;]+);/g)) {
    const [, name, value] = item;
    if (name !== undefined && value !== undefined) found.set(name, value.trim());
  }
  return found;
}

const STYLES = file("/src/styles.css");
const LIGHT = variables(STYLES, /^:root \{/m);
const DARK = variables(STYLES, /@media \(prefers-color-scheme: dark\) \{\s*:root \{/);
const WINDOW = variables(file("/src/features/agentWindow/agentWindow.css"), /^\.agent-window \{/m);

/** The colour of a variable of the window, or a literal colour. */
function colour(name: string): string {
  const value = name.startsWith("--") ? WINDOW.get(name) : name;
  if (value === undefined || !/^#[0-9a-f]{6}$/i.test(value)) {
    throw new Error(`${name} is not a colour of the window: ${value}`);
  }
  return value;
}

function channels(hex: string): [number, number, number] {
  const value = Number.parseInt(hex.slice(1), 16);
  return [(value >> 16) & 0xff, (value >> 8) & 0xff, value & 0xff];
}

function luminance(rgb: readonly number[]): number {
  const [r = 0, g = 0, b = 0] = rgb.map((channel) => {
    const c = channel / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** The WCAG contrast of `fg` (with `opacity` over `bg`) on `bg`. */
function contrast(fg: string, bg: string, opacity = 1): number {
  const back = channels(bg);
  const front = channels(fg).map((c, index) => c * opacity + (back[index] ?? 0) * (1 - opacity));
  const [light, dark] = [luminance(front), luminance(back)].sort((a, b) => b - a);
  return ((light ?? 0) + 0.05) / ((dark ?? 0) + 0.05);
}

/**
 * Each pair of colours of the window: what shows, the text (or the line)
 * colour, the background, the opacity of the text, and the least contrast
 * (4.5 for text, 3 for the focus ring).
 */
const PAIRS: readonly [string, string, string, number, number][] = [
  ["text of the history", "--agent-text", "--agent-bg", 1, 4.5],
  ["text of the header", "--agent-text", "--agent-surface", 1, 4.5],
  ["live text (opacity 0.85)", "--agent-text", "--agent-bg", 0.85, 4.5],
  ["muted text, turn facts, results, fold buttons", "--agent-muted", "--agent-bg", 1, 4.5],
  ["muted text of the header (role, facts)", "--agent-muted", "--agent-surface", 1, 4.5],
  ["button text (Stop turn, Load older turns, …)", "--agent-text", "--color-surface-muted", 1, 4.5],
  ["turn title, session line, bus tool", "--agent-accent", "--agent-bg", 1, 4.5],
  ["Jump to newest", "--agent-accent", "--agent-surface", 1, 4.5],
  ["tool mark", "--agent-ok", "--agent-bg", 1, 4.5],
  ["failed result, error row", "--agent-error", "--agent-bg", 1, 4.5],
  ["mark line of a compaction or a restart (#459, issue 5)", "--agent-muted", "--agent-bg", 1, 4.5],
  ["mark of a plan step, mark line of the moderator", "--agent-accent", "--agent-bg", 1, 4.5],
  ["field error in the history", "--color-error", "--agent-bg", 1, 4.5],
  ["field error in the header (Stop turn)", "--color-error", "--agent-surface", 1, 4.5],
  ["read error (alert) in the error notice", "--color-error", "--color-error-bg", 1, 4.5],
  ["Read again in the error notice", "--color-error", "--color-surface-muted", 1, 4.5],
  ["deleted room (status) in the error notice", "--agent-text", "--color-error-bg", 1, 4.5],
  ["focus ring on the history", "--color-focus", "--agent-bg", 1, 3],
  ["focus ring on the header", "--color-focus", "--agent-surface", 1, 3],
  ["focus ring on a button", "--color-focus", "--color-surface-muted", 1, 3],
];

describe("the colours of the agent window", () => {
  test("each --color-* of styles.css has its dark value in .agent-window", () => {
    const names = new Set(
      [...LIGHT.keys(), ...DARK.keys()].filter((name) => name.startsWith("--color-")),
    );
    expect(names.size).toBeGreaterThan(10);
    for (const name of names) {
      expect(DARK.get(name), `${name} has a dark value in styles.css`).toBeDefined();
      expect(WINDOW.get(name), `${name} in .agent-window`).toBe(DARK.get(name));
    }
  });

  test.each(PAIRS)("%s: contrast at least the limit", (_what, fg, bg, opacity, least) => {
    expect(contrast(colour(fg), colour(bg), opacity)).toBeGreaterThanOrEqual(least);
  });

  test("the contrast function gives the known values", () => {
    expect(contrast("#ffffff", "#000000")).toBeCloseTo(21, 5);
    expect(contrast("#777777", "#ffffff")).toBeCloseTo(4.48, 2);
  });
});
