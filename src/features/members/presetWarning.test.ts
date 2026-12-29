import { describe, expect, test } from "vitest";
import type { MemberKind } from "../../bindings/MemberKind";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { member } from "../../state/testing";
import { type PresetWarning, presetWarning, roomWarnings } from "./presetWarning";

/** A value that the type cannot hold: the core is newer than the UI. */
function fromNewerCore<T>(value: unknown): T {
  return value as T;
}

// One row for each preset and each kind. `satisfies Record` makes a new value
// in the bindings fail the type check of this file, as it fails the `never`
// checks of `presetWarning.ts`.
const AGENT = {
  full_auto: "full_auto",
  ask: null,
  edit_worktree: null,
} satisfies Record<PermissionPreset, PresetWarning>;

const KINDS = {
  agent: "agent",
  human: "none",
  external: "none",
} satisfies Record<MemberKind, "agent" | "none">;

describe("presetWarning fails closed", () => {
  test.each(Object.entries(AGENT))("an agent on %s gives %s", (preset, warning) => {
    expect(presetWarning(fromNewerCore<PermissionPreset>(preset), "agent")).toBe(warning);
  });

  test("an agent with no preset gives unknown", () => {
    expect(presetWarning(null, "agent")).toBe("unknown");
  });

  test("an agent with a preset from a newer core gives unknown", () => {
    expect(presetWarning(fromNewerCore("bypass"), "agent")).toBe("unknown");
    expect(presetWarning(fromNewerCore(""), "agent")).toBe("unknown");
    expect(presetWarning(fromNewerCore(42), "agent")).toBe("unknown");
  });

  test.each(Object.entries(KINDS))("kind %s", (kind, rule) => {
    const value = fromNewerCore<MemberKind>(kind);
    for (const preset of [null, "full_auto", "ask", "edit_worktree", "bypass"] as const) {
      const result = presetWarning(fromNewerCore(preset), value);
      if (rule === "none") {
        expect(result).toBeNull();
      } else {
        expect(result).toBe(presetWarning(fromNewerCore(preset), "agent"));
      }
    }
  });

  test("a member kind from a newer core: only a known safe preset gives no warning", () => {
    const kind = fromNewerCore<MemberKind>("moderator");
    expect(presetWarning(null, kind)).toBe("unknown");
    expect(presetWarning(fromNewerCore("bypass"), kind)).toBe("unknown");
    expect(presetWarning("full_auto", kind)).toBe("full_auto");
    expect(presetWarning("ask", kind)).toBeNull();
    expect(presetWarning("edit_worktree", kind)).toBeNull();
  });
});

describe("roomWarnings", () => {
  test("gives each warning of the members that are not removed, one time, in a fixed order", () => {
    expect(roomWarnings([])).toEqual([]);
    expect(roomWarnings([member("a", { permissionPreset: "ask" })])).toEqual([]);
    expect(roomWarnings([member("a"), member("b")])).toEqual(["full_auto"]);
    expect(
      roomWarnings([member("a", { permissionPreset: null }), member("b"), member("c")]),
    ).toEqual(["full_auto", "unknown"]);
    expect(roomWarnings([member("a", { removed: true }), member("b", { kind: "human" })])).toEqual(
      [],
    );
    expect(
      roomWarnings([member("a", { kind: fromNewerCore("robot"), permissionPreset: null })]),
    ).toEqual(["unknown"]);
  });
});
