// The start values of a new moderator (docs/design-m5.md, section 14): the
// pure rules, and the fill of the moderator dialog (Add moderator at the
// open, a new provider in the wizard and at a replace), with the hint under
// the Model field.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { type JSX, useRef, useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { ModelOption } from "../../bindings/ModelOption";
import type { NewModerator } from "../../bindings/NewModerator";
import type { RoleDefault } from "../../bindings/RoleDefault";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import { provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { AgentDialog } from "./AgentDialog";
import {
  MODERATOR_MODEL_HINT,
  moderatorStartEffort,
  moderatorStartModel,
  moderatorStartProvider,
  moderatorStartValues,
} from "./moderatorStart";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const MODELS: ModelOption[] = [
  { id: "big", displayName: "Big", isDefault: true, effortLevels: ["low", "high"] },
  { id: "fast", displayName: "Fast", isDefault: false, effortLevels: ["low", "medium"] },
  { id: "flat", displayName: "Flat", isDefault: false, effortLevels: [] },
];

const SUGGEST = { model: "fast", effort: "medium" } as const;
const PLAIN = provider("p-plain");
const SUGGESTING = provider("p-suggest", { moderatorDefault: SUGGEST });
const OFF = provider("p-off", { usable: false });

describe("the rules of section 14", () => {
  test("the provider: the role default when usable, else the first usable one", () => {
    const role = (id: string | null): RoleDefault => ({ provider: id, model: null, effort: null });
    expect(moderatorStartProvider([OFF, PLAIN, SUGGESTING], undefined)).toBe("p-plain");
    expect(moderatorStartProvider([OFF, PLAIN, SUGGESTING], role("p-suggest"))).toBe("p-suggest");
    expect(moderatorStartProvider([OFF, PLAIN, SUGGESTING], role("p-off"))).toBe("p-plain");
    expect(moderatorStartProvider([OFF, PLAIN], role(null))).toBe("p-plain");
    expect(moderatorStartProvider([OFF], undefined)).toBe("");
  });

  test("the model: the role default, then the suggestion, each only in the list", () => {
    expect(moderatorStartModel(MODELS, SUGGEST, "big")).toBe("big");
    expect(moderatorStartModel(MODELS, SUGGEST, "gone")).toBe("fast");
    expect(moderatorStartModel(MODELS, { model: "gone", effort: null })).toBeNull();
    expect(moderatorStartModel(MODELS, null)).toBeNull();
    expect(moderatorStartModel(null, SUGGEST, "big")).toBeNull();
  });

  test("the effort: the role default, the suggestion of its model, then low, each only when the model has it", () => {
    expect(moderatorStartEffort(MODELS, "big", SUGGEST, "high")).toBe("high");
    expect(moderatorStartEffort(MODELS, "fast", SUGGEST)).toBe("medium");
    // The effort of the suggestion is for its own model.
    expect(moderatorStartEffort(MODELS, "big", SUGGEST)).toBe("low");
    expect(moderatorStartEffort(MODELS, "fast", { model: "fast", effort: "max" })).toBe("low");
    expect(moderatorStartEffort(MODELS, "flat", SUGGEST)).toBeNull();
    expect(moderatorStartEffort(MODELS, null, null)).toBe("low");
    expect(moderatorStartEffort(null, null, null)).toBeNull();
  });

  test("the role default applies only to its own provider", () => {
    const role: RoleDefault = { provider: "p-plain", model: "big", effort: "high" };
    expect(moderatorStartValues(PLAIN, MODELS, role)).toEqual({ model: "big", effort: "high" });
    expect(moderatorStartValues(SUGGESTING, MODELS, role)).toEqual({
      model: "fast",
      effort: "medium",
    });
  });
});

const MODERATOR: NewModerator = {
  name: "moderator",
  settings: {
    provider: "p-plain",
    model: null,
    effort: null,
    about: "",
    prompt: "Decide.",
    contextPolicy: null,
    compactThreshold: null,
  },
};

function Harness(props: {
  mode: "new" | "add" | "replace";
  fillOnOpen?: RoleDefault;
  onValue: (value: NewModerator) => void;
}): JSX.Element {
  const [value, setValue] = useState(MODERATOR);
  const opener = useRef<HTMLButtonElement>(null);
  return (
    <AgentDialog
      kind="moderator"
      mode={props.mode}
      title="Moderator"
      value={value}
      providers={[PLAIN, SUGGESTING]}
      defaults={AGENT_DEFAULTS}
      listModels={() => Promise.resolve({ models: MODELS, fromFallback: false })}
      roomPromptBytes={0}
      onChange={(next) => {
        props.onValue(next);
        setValue(next);
      }}
      onSubmit={() => Promise.resolve()}
      onClose={() => undefined}
      returnFocus={[opener]}
      fillOnOpen={props.fillOnOpen}
    />
  );
}

function select(label: string): HTMLSelectElement {
  return within(screen.getByRole("dialog")).getByLabelText<HTMLSelectElement>(label);
}

describe("the moderator dialog", () => {
  test("Add moderator starts from the start values, with the hint under the model", async () => {
    const onValue = vi.fn();
    render(<Harness mode="add" onValue={onValue} />);
    await settle();
    expect(select("Model").value).toBe("");
    expect(select("Effort").value).toBe("low");
    const hint = screen.getByText(MODERATOR_MODEL_HINT);
    expect(select("Model").getAttribute("aria-describedby")).toContain(hint.id);
    expect(MODERATOR_MODEL_HINT).toBe(
      "Each message between agents costs one turn of the moderator. A fast model keeps the wait short.",
    );
  });

  test("Add moderator with a role default: the role sets its fields, the start values the rest", async () => {
    render(
      <Harness
        mode="add"
        fillOnOpen={{ provider: "p-suggest", model: null, effort: "low" }}
        onValue={() => undefined}
      />,
    );
    await settle();
    expect(select("Provider").value).toBe("p-suggest");
    // The model of the suggestion; the effort of the role default.
    expect(select("Model").value).toBe("fast");
    expect(select("Effort").value).toBe("low");
  });

  test.each(["new", "replace"] as const)(
    "%s: a new provider takes its start values; the open changes nothing",
    async (mode) => {
      const onValue = vi.fn();
      render(<Harness mode={mode} onValue={onValue} />);
      await settle();
      expect(onValue).not.toHaveBeenCalled();
      await settle(() => fireEvent.change(select("Provider"), { target: { value: "p-suggest" } }));
      expect(select("Model").value).toBe("fast");
      expect(select("Effort").value).toBe("medium");
      // A choice of the user stays.
      fireEvent.change(select("Effort"), { target: { value: "low" } });
      expect(select("Effort").value).toBe("low");
    },
  );
});
