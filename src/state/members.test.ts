// @vitest-environment node

import { expect, test } from "vitest";
import type { MemberKind } from "../bindings/MemberKind";
import type { PermissionPreset } from "../bindings/PermissionPreset";
import { isRemoved, presetWarning } from "./members";
import { member } from "./testing";

test("isRemoved reads MemberView.removed", () => {
  expect(isRemoved(member("a"))).toBe(false);
  expect(isRemoved(member("a", { removed: true }))).toBe(true);
});

test.each<[MemberKind, PermissionPreset | null, ReturnType<typeof presetWarning>]>([
  ["agent", "full_auto", "full_auto"],
  ["agent", "edit_worktree", null],
  ["agent", "ask", null],
  ["agent", null, "unknown"],
  ["human", null, null],
  ["human", "full_auto", null],
  ["external", "full_auto", null],
])("presetWarning(%s, %s) is %s", (kind, preset, warning) => {
  expect(presetWarning(preset, kind)).toBe(warning);
});

test("an unknown preset or an unknown kind fails closed", () => {
  const unknownPreset: PermissionPreset = JSON.parse('"turbo"');
  const unknownKind: MemberKind = JSON.parse('"robot"');
  expect(presetWarning(unknownPreset, "agent")).toBe("unknown");
  expect(presetWarning(null, unknownKind)).toBe("unknown");
  expect(presetWarning("edit_worktree", unknownKind)).toBeNull();
});
