import { describe, expect, test } from "vitest";
import type { MemberKind } from "../../bindings/MemberKind";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { member } from "../../state/testing";
import {
  effectivePreset,
  memberWarning,
  type PresetWarning,
  presetWarning,
  roomWarnings,
} from "./presetWarning";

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
    expect(roomWarnings([], false)).toEqual([]);
    expect(roomWarnings([member("a", { permissionPreset: "ask" })], false)).toEqual([]);
    expect(roomWarnings([member("a"), member("b")], false)).toEqual(["full_auto"]);
    expect(
      roomWarnings([member("a", { permissionPreset: null }), member("b"), member("c")], false),
    ).toEqual(["full_auto", "unknown"]);
    expect(
      roomWarnings([member("a", { removed: true }), member("b", { kind: "human" })], false),
    ).toEqual([]);
    expect(
      roomWarnings([member("a", { kind: fromNewerCore("robot"), permissionPreset: null })], false),
    ).toEqual(["unknown"]);
  });
});

// #500: the room switch "Full auto for every agent" (docs/design-m3.md, section 19).
describe("the room switch", () => {
  test("gives Full auto to each agent, but not to the moderator or the human", () => {
    const agent = member("a", { permissionPreset: "ask" });
    const moderator = member("m", { permissionPreset: "ask", isModerator: true });
    const human = member("h", { kind: "human", permissionPreset: null });
    expect(effectivePreset(agent, true)).toBe("full_auto");
    expect(effectivePreset(agent, false)).toBe("ask");
    expect(effectivePreset(moderator, true)).toBe("ask");
    expect(effectivePreset(human, true)).toBeNull();
    expect(memberWarning(agent, true)).toBe("full_auto");
    expect(memberWarning(agent, false)).toBeNull();
    expect(memberWarning(moderator, true)).toBeNull();
    expect(memberWarning(human, true)).toBeNull();
  });

  test("off gives each agent its own preset again", () => {
    const agents = [
      member("a", { permissionPreset: "ask" }),
      member("b", { permissionPreset: "edit_worktree" }),
    ];
    expect(roomWarnings(agents, true)).toEqual(["full_auto"]);
    expect(roomWarnings(agents, false)).toEqual([]);
  });

  test("a moderator alone gives no warning with the switch on", () => {
    expect(
      roomWarnings([member("m", { permissionPreset: "ask", isModerator: true })], true),
    ).toEqual([]);
  });

  // Review of PR #516: a change applies when the running turn ends.
  test("off with a process that still has Full auto gives full_auto_ending", () => {
    const running = member("a", { permissionPreset: "ask", processPreset: "full_auto" });
    expect(memberWarning(running, false)).toBe("full_auto_ending");
    // On: the warning is Full auto, not the ending.
    expect(memberWarning(running, true)).toBe("full_auto");
    expect(roomWarnings([running], false)).toEqual(["full_auto_ending"]);
    // After the turn the process has the new preset: no warning.
    expect(memberWarning({ ...running, processPreset: "ask" }, false)).toBeNull();
    // The rule fails closed: a report of Full auto shows the warning, also
    // for the moderator. A removed member does not run: no warning.
    const moderator = member("m", {
      permissionPreset: "ask",
      isModerator: true,
      processPreset: "full_auto",
    });
    expect(memberWarning(moderator, false)).toBe("full_auto_ending");
    expect(roomWarnings([{ ...running, removed: true }], false)).toEqual([]);
  });

  test("an Edit of one agent from Full auto gives full_auto_ending until the turn ends", () => {
    const edited = member("a", { permissionPreset: "edit_worktree", processPreset: "full_auto" });
    expect(memberWarning(edited, false)).toBe("full_auto_ending");
  });
});
