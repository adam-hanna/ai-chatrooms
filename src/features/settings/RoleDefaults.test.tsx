// The role defaults of the group "Defaults for new agents" (PRD 11.8;
// docs/design-m4.md, sections 3.1 and 9; issue 5.1), and the preset help
// from the catalog texts of each provider.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { CoreError } from "../../core/errors";
import { deferred, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { ROLE_PRESETS } from "../agentForm/rolePresets";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import {
  AgentDefaultsGroup,
  MODERATOR_PRESET_NOTE,
  MODERATOR_WORKTREE_NOTE,
} from "./AgentDefaultsGroup";
import {
  effortLevels,
  MODERATOR_ROW_HINT,
  MODERATOR_ROW_LABEL,
  normalRoles,
  withModel,
} from "./RoleDefaultsEditor";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const MODELS: ModelOptions = {
  models: [
    { id: "m-big", displayName: "Big", isDefault: true, effortLevels: ["low", "high"] },
    { id: "m-small", displayName: "Small", isDefault: false, effortLevels: ["low"] },
    { id: "m-plain", displayName: "Plain", isDefault: false, effortLevels: [] },
  ],
  fromFallback: false,
};

const PROVIDERS = [provider("a", { displayName: "Alpha" }), provider("b", { displayName: "Beta" })];

function renderGroup(
  defaults: AgentDefaults = BUILT_IN_DEFAULTS,
  loadModels: (provider: string) => Promise<ModelOptions> = () => Promise.resolve(MODELS),
) {
  const save = vi.fn((_next: AgentDefaults, _expected: PermissionPreset) => Promise.resolve());
  const load = vi.fn(loadModels);
  const view = render(
    <AgentDefaultsGroup
      defaults={defaults}
      providers={PROVIDERS}
      loadModels={load}
      onSave={save}
    />,
  );
  return { ...view, save, load };
}

function select(label: string): HTMLSelectElement {
  return screen.getByLabelText<HTMLSelectElement>(label);
}

/** The texts of the options, with the bidi isolation marks of the names removed. */
function options(label: string): string[] {
  return [...select(label).options].map((option) => option.text.replace(/[\u2068\u2069]/g, ""));
}

const ROLE = ROLE_PRESETS[1]?.role ?? "implementer";

describe("the role defaults", () => {
  test("each role preset has a provider, a model and an effort, with no default at first", async () => {
    const { load } = renderGroup();
    await settle();
    for (const preset of ROLE_PRESETS) {
      expect(select(`Provider for ${preset.role}`).value).toBe("");
      expect(select(`Model for ${preset.role}`).disabled).toBe(true);
      expect(select(`Effort for ${preset.role}`).disabled).toBe(true);
    }
    expect(options(`Provider for ${ROLE}`)).toEqual(["No default", "Alpha", "Beta"]);
    expect(load).not.toHaveBeenCalled();
  });

  test("a provider reads its models; the effort follows the model; Save sends the roles", async () => {
    const { save, load } = renderGroup();
    await settle();
    await settle(() =>
      fireEvent.change(select(`Provider for ${ROLE}`), { target: { value: "b" } }),
    );
    expect(load).toHaveBeenCalledWith("b");
    expect(options(`Model for ${ROLE}`)).toEqual([
      "Provider default",
      "Big (default)",
      "Small",
      "Plain",
    ]);
    // With the provider default, the effort levels are those of the default model.
    expect(options(`Effort for ${ROLE}`)).toEqual(["Model default", "Low", "High"]);
    fireEvent.change(select(`Effort for ${ROLE}`), { target: { value: "high" } });
    // A model with no "high" drops the effort.
    fireEvent.change(select(`Model for ${ROLE}`), { target: { value: "m-small" } });
    expect(select(`Effort for ${ROLE}`).value).toBe("");
    fireEvent.change(select(`Effort for ${ROLE}`), { target: { value: "low" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(save).toHaveBeenCalledWith(
      {
        ...BUILT_IN_DEFAULTS,
        roles: { [ROLE]: { provider: "b", model: "m-small", effort: "low" } },
      },
      BUILT_IN_DEFAULTS.permissionPreset,
    );
  });

  test("a new provider clears the model and the effort; No default clears the role", async () => {
    const { save } = renderGroup({
      ...BUILT_IN_DEFAULTS,
      roles: { [ROLE]: { provider: "a", model: "m-big", effort: "high" } },
    });
    await settle();
    expect(select(`Model for ${ROLE}`).value).toBe("m-big");
    expect(select(`Effort for ${ROLE}`).value).toBe("high");
    fireEvent.change(select(`Provider for ${ROLE}`), { target: { value: "b" } });
    await settle();
    expect(select(`Model for ${ROLE}`).value).toBe("");
    expect(select(`Effort for ${ROLE}`).value).toBe("");
    fireEvent.change(select(`Provider for ${ROLE}`), { target: { value: "" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(save).toHaveBeenCalledWith(
      { ...BUILT_IN_DEFAULTS, roles: {} },
      BUILT_IN_DEFAULTS.permissionPreset,
    );
  });

  test("a saved model that the list lacks shows its note; an unknown provider shows its ID", async () => {
    renderGroup({
      ...BUILT_IN_DEFAULTS,
      roles: {
        [ROLE]: { provider: "a", model: "m-gone", effort: null },
        tester: { provider: "x", model: null, effort: null },
      },
    });
    await settle();
    expect(options(`Model for ${ROLE}`)).toContain("m-gone (no longer offered)");
    expect(
      screen.getByText(
        "The provider no longer offers the saved model. A new agent gets the default model.",
      ),
    ).toBeTruthy();
    expect(options("Provider for tester")).toContain("x (not found)");
    // No change: nothing to save.
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Save" }).disabled).toBe(true);
  });

  test("the models are read, failed and read again; the fallback list has its note", async () => {
    const first = deferred<ModelOptions>();
    let calls = 0;
    renderGroup(BUILT_IN_DEFAULTS, () => {
      calls += 1;
      return calls === 1 ? first.promise : Promise.resolve({ ...MODELS, fromFallback: true });
    });
    await settle();
    fireEvent.change(select(`Provider for ${ROLE}`), { target: { value: "a" } });
    await settle();
    expect(screen.getByText("Reading the models…")).toBeTruthy();
    await settle(() => first.reject(new CoreError("unavailable", "the CLI did not answer")));
    expect(screen.getByText("The models could not be read: the CLI did not answer")).toBeTruthy();
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: "Read the models again" })),
    );
    expect(calls).toBe(2);
    expect(
      screen.getByText("The CLI did not give its list of models. The list comes from the app."),
    ).toBeTruthy();
  });

  test("the rules of the model and the effort", () => {
    expect(effortLevels(MODELS.models, null)).toEqual(["low", "high"]);
    expect(effortLevels(MODELS.models, "m-plain")).toEqual([]);
    expect(effortLevels(MODELS.models, "m-none")).toEqual([]);
    const value = { provider: "a", model: "m-big", effort: "high" } as const;
    expect(withModel(value, "m-small", MODELS.models).effort).toBeNull();
    expect(withModel({ ...value, effort: "low" }, "m-small", MODELS.models).effort).toBe("low");
    // With no list, the effort cannot be checked and goes.
    expect(withModel(value, "m-big", null).effort).toBeNull();
    expect(
      normalRoles({
        b: { provider: null, model: null, effort: null },
        a: { provider: "a", model: null, effort: null },
      }),
    ).toEqual({ a: { provider: "a", model: null, effort: null } });
  });
});

describe("the moderator (design-m5 15.6)", () => {
  test("its row is first, with its label and hint; the preset and the worktree say it has none", async () => {
    renderGroup();
    await settle();
    const legends = [...document.querySelectorAll(".settings-role-name")].map(
      (legend) => legend.textContent,
    );
    expect(legends[0]).toBe(MODERATOR_ROW_LABEL);
    expect(MODERATOR_ROW_LABEL).toBe("Moderator (each new room)");
    expect(legends.slice(1)).toEqual(
      ROLE_PRESETS.filter((preset) => preset.role !== "moderator").map((preset) => preset.role),
    );
    const row = screen.getByRole("group", { name: MODERATOR_ROW_LABEL });
    expect(row.getAttribute("aria-describedby")).not.toBeNull();
    expect(document.getElementById(row.getAttribute("aria-describedby") ?? "")?.textContent).toBe(
      "The moderator decides each message between agents. A fast model keeps the wait short and costs less.",
    );
    expect(MODERATOR_ROW_HINT).toContain("A fast model");
    const presetHelp = document.getElementById(
      select("Permission preset").getAttribute("aria-describedby") ?? "",
    );
    expect(presetHelp?.textContent).toContain(
      "Permissions: the most limited. The moderator gets no worktree, and the app denies each permission request.",
    );
    const worktree = screen.getByRole("checkbox", { name: "Own git worktree" });
    expect(
      document.getElementById(worktree.getAttribute("aria-describedby") ?? "")?.textContent,
    ).toContain(MODERATOR_WORKTREE_NOTE);
    expect(MODERATOR_WORKTREE_NOTE).toBe("Not for the moderator.");
  });

  test("Save sends the role default of the moderator that the wizard then uses", async () => {
    const { save } = renderGroup();
    await settle();
    fireEvent.change(select("Provider for moderator"), { target: { value: "b" } });
    await settle();
    fireEvent.change(select("Model for moderator"), { target: { value: "m-small" } });
    fireEvent.change(select("Effort for moderator"), { target: { value: "low" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Save" })));
    expect(save.mock.calls.at(-1)?.[0].roles).toEqual({
      moderator: { provider: "b", model: "m-small", effort: "low" },
    });
  });
});

describe("the preset help", () => {
  function texts(help: { [preset: string]: string }, note: string | null = null) {
    return { presetHelp: help, settingsNote: note, adoptNote: null, approvalNote: null };
  }

  function helpLines(): string[] {
    const help = document.getElementById(
      select("Permission preset").getAttribute("aria-describedby") ?? "",
    );
    return [...(help?.querySelectorAll("p") ?? [])].map((line) => line.textContent ?? "");
  }

  test("it comes from the catalog texts, with no name twice and one line for a shared text", async () => {
    render(
      <AgentDefaultsGroup
        defaults={BUILT_IN_DEFAULTS}
        providers={[
          provider("a", {
            displayName: "Alpha",
            texts: texts(
              { edit_worktree: "Alpha asks before commands.", ask: "Each edit asks." },
              "Allow rules in your settings also apply.",
            ),
          }),
          provider("b", {
            displayName: "Beta",
            texts: texts({ edit_worktree: "Edits run with no request.", ask: "Each edit asks." }),
          }),
          provider("c", {
            displayName: "Gamma",
            texts: texts({}, "Allow rules in your settings also apply."),
          }),
        ]}
        loadModels={() => Promise.resolve(MODELS)}
        onSave={() => Promise.resolve()}
      />,
    );
    await settle();
    // A line that starts with its provider name gets no second name. A note
    // that two providers share shows one time.
    expect(helpLines()).toEqual([
      "Alpha asks before commands.",
      "Beta: Edits run with no request.",
      "Allow rules in your settings also apply.",
      MODERATOR_PRESET_NOTE,
    ]);
    // The same line of each provider shows one time, with no name.
    fireEvent.change(select("Permission preset"), { target: { value: "ask" } });
    expect(helpLines()).toEqual([
      "Each edit asks.",
      "Allow rules in your settings also apply.",
      MODERATOR_PRESET_NOTE,
    ]);
  });
});
