// Checks that limits.ts mirrors src-tauri/src/model/settings.rs.

import { expect, test } from "vitest";
import { DEFAULT_ROOM_SETTINGS, SETTINGS_LIMITS } from "./limits";

const rust: string =
  Object.values(
    import.meta.glob<string>("../../../src-tauri/src/model/settings.rs", {
      query: "?raw",
      import: "default",
      eager: true,
    }),
  )[0] ?? "";

function camel(name: string): string {
  return name.replace(/_([a-z])/g, (_, letter: string) => letter.toUpperCase());
}

function number(text: string): number {
  return Number(text.replaceAll("_", ""));
}

/** The body of the first `{ ... }` after `start`, with nested braces. */
function block(start: string): string {
  const at = rust.indexOf(start);
  expect(at, start).toBeGreaterThanOrEqual(0);
  const open = rust.indexOf("{", at + start.length);
  let depth = 0;
  for (let index = open; index < rust.length; index += 1) {
    if (rust[index] === "{") depth += 1;
    if (rust[index] === "}") {
      depth -= 1;
      if (depth === 0) return rust.slice(open + 1, index);
    }
  }
  throw new Error(`no end of ${start}`);
}

test("the defaults equal RoomSettings::default", () => {
  const body = block("fn default() -> Self {\n        Self");
  const fields = Object.fromEntries(
    // Issue #447: a count limit is `Some(n)`, or `None` for no limit.
    [...body.matchAll(/(\w+):\s*(None|Some\(([\d_]+)\)|[\d_]+)/g)].map(([, name, value, inner]) => [
      camel(name ?? ""),
      value === "None" ? null : number(inner ?? value ?? ""),
    ]),
  );
  expect(fields).toEqual(DEFAULT_ROOM_SETTINGS);
});

test("the limits equal SETTINGS_LIMITS", () => {
  const body = block("pub const SETTINGS_LIMITS: SettingsLimits = SettingsLimits");
  const fields = Object.fromEntries(
    [
      ...body.matchAll(/(\w+):\s*SettingRange\s*\{\s*min:\s*([\d_]+),\s*max:\s*([\d_]+),?\s*\}/g),
    ].map(([, name, min, max]) => [
      camel(name ?? ""),
      { min: number(min ?? ""), max: number(max ?? "") },
    ]),
  );
  expect(fields).toEqual(SETTINGS_LIMITS);
});
