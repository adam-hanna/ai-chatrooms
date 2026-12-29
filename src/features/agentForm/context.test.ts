// Checks that context.ts mirrors src-tauri/src/model/settings.rs and
// context.rs.

import { expect, test } from "vitest";
import type { ContextPolicy } from "../../bindings/ContextPolicy";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { BUILT_IN_DEFAULTS, THRESHOLD_MAX, THRESHOLD_MIN } from "../members/agentSettings";
import { POLICIES, POLICY_TEXT, PRESETS } from "./context";

function source(path: string): string {
  const files = import.meta.glob<string>(
    ["../../../src-tauri/src/model/settings.rs", "../../../src-tauri/src/model/context.rs"],
    { query: "?raw", import: "default", eager: true },
  );
  return files[path] ?? "";
}

const settings = source("../../../src-tauri/src/model/settings.rs");
const context = source("../../../src-tauri/src/model/context.rs");

test("the threshold range equals COMPACT_THRESHOLD_RANGE", () => {
  const found = /COMPACT_THRESHOLD_RANGE: RangeInclusive<u8> = (\d+)\.\.=(\d+);/.exec(settings);
  expect(found?.slice(1, 3).map(Number)).toEqual([THRESHOLD_MIN, THRESHOLD_MAX]);
});

test("the built-in defaults equal AgentDefaults::default", () => {
  const start = settings.indexOf("impl Default for AgentDefaults");
  expect(start).toBeGreaterThanOrEqual(0);
  const body = settings.slice(start, settings.indexOf("}\n}", start));
  const threshold = /DEFAULT_COMPACT_THRESHOLD: u8 = (\d+);/.exec(settings)?.[1];
  const value = (name: string) => new RegExp(`${name}: ([\\w:]+),`).exec(body)?.[1];
  expect(value("permission_preset")).toBe(
    `PermissionPreset::${pascal(BUILT_IN_DEFAULTS.permissionPreset)}`,
  );
  expect(value("worker_policy")).toBe(`ContextPolicy::${pascal(BUILT_IN_DEFAULTS.workerPolicy)}`);
  expect(value("moderator_policy")).toBe(
    `ContextPolicy::${pascal(BUILT_IN_DEFAULTS.moderatorPolicy)}`,
  );
  expect(value("compact_threshold")).toBe("DEFAULT_COMPACT_THRESHOLD");
  expect(Number(threshold)).toBe(BUILT_IN_DEFAULTS.compactThreshold);
  expect(value("worktree")).toBe(String(BUILT_IN_DEFAULTS.worktree));
});

test("the policies are the values of ContextPolicy", () => {
  const found = /text_enum!\(ContextPolicy \{([^}]*)\}/.exec(context)?.[1] ?? "";
  const values = [...found.matchAll(/=> "(\w+)"/g)].map((match) => match[1]);
  expect(values).toEqual(POLICIES);
});

test("the presets and the policies are in a fixed order", () => {
  expect(PRESETS).toEqual<PermissionPreset[]>(["ask", "edit_worktree", "full_auto"]);
  expect(POLICIES).toEqual<ContextPolicy[]>(["compact", "restart", "manual"]);
});

function pascal(value: string): string {
  return value
    .split("_")
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join("");
}

// #459 (docs/design-agent-view.md, section 6.5): the policy manual turns off
// only the threshold. The moderator can still compact or restart the agent.
test("the hint of manual names the moderator", () => {
  expect(POLICY_TEXT.manual.hint).toBe(
    "The app does nothing at the threshold. You or the moderator compact or restart the agent.",
  );
});
