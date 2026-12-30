// The shared rules between a member, the agent form and the settings of an
// agent (docs/design-m3.md, sections 3.2, 10.1 and 12).

import { describe, expect, test } from "vitest";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import { member } from "../../state/testing";
import { emptyAgent } from "../wizard/draft";
import {
  agentOfMember,
  BUILT_IN_DEFAULTS,
  defaultFields,
  memberPreset,
  settingsOf,
  THRESHOLD_MAX,
  THRESHOLD_MIN,
  thresholdError,
  withDefaults,
  withPolicy,
} from "./agentSettings";

describe("a member in the form", () => {
  test("each field of the member, with the prompt from the core", () => {
    const value = agentOfMember(
      member("impl", {
        role: "implementer",
        about: "Writes the parser.",
        model: "m",
        effort: "high",
        permissionPreset: "ask",
        contextPolicy: "manual",
        compactThreshold: 60,
        worktreePath: "/w",
      }),
      "Fix the parser.",
    );
    expect(value).toEqual({
      name: "impl",
      role: "implementer",
      about: "Writes the parser.",
      provider: "provider-a",
      model: "m",
      effort: "high",
      prompt: "Fix the parser.",
      isModerator: false,
      worktree: true,
      permissionPreset: "ask",
      contextPolicy: "manual",
      compactThreshold: 60,
    });
  });

  test("no stored preset is Edit in worktree, as the launch of the core (#361)", () => {
    const old = member("impl", { permissionPreset: null });
    expect(memberPreset(old)).toBe("edit_worktree");
    expect(agentOfMember(old, "p").permissionPreset).toBe("edit_worktree");
    expect(settingsOf(agentOfMember(old, "p"), old).permissionPreset).toBe("edit_worktree");
  });

  test("the settings keep the role and the prompt as typed (#293), and an empty model is the CLI default", () => {
    const impl = member("impl");
    const value = { ...agentOfMember(impl, "  p \n"), role: " r ", model: "  " };
    expect(settingsOf(value, impl)).toMatchObject({ role: " r ", prompt: "  p \n", model: null });
  });

  test("a role or a prompt of white space only goes as an empty text", () => {
    const impl = member("impl");
    const value = { ...agentOfMember(impl, " \n\t "), role: "   " };
    expect(settingsOf(value, impl)).toMatchObject({ role: "", prompt: "" });
  });

  test("a form with no policy or threshold keeps the values of the member", () => {
    const impl = member("impl", { contextPolicy: "restart", compactThreshold: 90 });
    const value = { ...agentOfMember(impl, "p"), contextPolicy: null, compactThreshold: null };
    expect(settingsOf(value, impl)).toMatchObject({
      contextPolicy: "restart",
      compactThreshold: 90,
    });
  });
});

describe("thresholdError", () => {
  test.each([
    [null, true],
    [THRESHOLD_MIN, true],
    [THRESHOLD_MAX, true],
    [THRESHOLD_MIN - 1, false],
    [THRESHOLD_MAX + 1, false],
    [60.5, false],
  ])("%s", (value, ok) => {
    expect(thresholdError(value) === null).toBe(ok);
  });
});

describe("the defaults of a new agent", () => {
  test("no defaults: the built-in defaults, never Full auto", () => {
    expect(defaultFields(undefined)).toEqual({
      permissionPreset: "edit_worktree",
      compactThreshold: 75,
    });
    expect(BUILT_IN_DEFAULTS.permissionPreset).toBe("edit_worktree");
  });

  test("defaults that come later replace only the fields that the user did not change", () => {
    const agent = { ...emptyAgent("p"), permissionPreset: "ask" as const, compactThreshold: 80 };
    const later = {
      ...AGENT_DEFAULTS,
      permissionPreset: "full_auto" as const,
      compactThreshold: 60,
    };
    expect(
      withDefaults(agent, later, { permissionPreset: true, compactThreshold: false }),
    ).toMatchObject({ permissionPreset: "ask", compactThreshold: 60 });
    expect(
      withDefaults(agent, later, { permissionPreset: false, compactThreshold: true }),
    ).toMatchObject({ permissionPreset: "full_auto", compactThreshold: 80 });
  });

  test("the policy of the role, from the defaults or the built-in defaults", () => {
    const agent = emptyAgent("p");
    const defaults = { ...AGENT_DEFAULTS, workerPolicy: "manual" as const };
    expect(withPolicy(agent, defaults).contextPolicy).toBe("manual");
    expect(withPolicy({ ...agent, isModerator: true }, defaults).contextPolicy).toBe("restart");
    expect(withPolicy(agent, undefined).contextPolicy).toBe("compact");
    expect(withPolicy({ ...agent, contextPolicy: "restart" }, defaults).contextPolicy).toBe(
      "restart",
    );
  });
});
