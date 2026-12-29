// The M4 parts of the agent form (docs/design-m4.md, sections 5.2, 5.5, 6.3
// and 9): the note of the fallback models, the role default fill, the adopt
// note of the catalog, and the status text of `other_credential`.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ModelOption } from "../../bindings/ModelOption";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewAgent } from "../../bindings/NewAgent";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { CoreError } from "../../core/errors";
import { deferred, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { emptyAgent } from "../wizard/draft";
import {
  AgentForm,
  type AgentFormProps,
  FALLBACK_MODELS_NOTE,
  NO_ADOPT,
  ROLE_MODEL_GONE_NOTE,
  ROLE_MODEL_UNREAD_NOTE,
  ROLE_PROVIDER_UNUSABLE_NOTE,
  roleFill,
} from "./AgentForm";
import { providerReasons, providerShortStatus } from "./providerText";
import { ROLE_PRESETS } from "./rolePresets";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function model(id: string, effortLevels: ModelOption["effortLevels"], isDefault = false) {
  return { id, displayName: `Model ${id}`, isDefault, effortLevels };
}

const MODELS_A: ModelOption[] = [model("a-1", ["low", "medium"], true), model("a-2", ["high"])];
const MODELS_B: ModelOption[] = [model("b-1", ["low"], true), model("b-2", ["low", "high"])];

const A = provider("a", { displayName: "Alpha CLI" });
const B = provider("b", { displayName: "Beta CLI" });
const OFF = provider("c", { displayName: "Gamma CLI", usable: false });

const REVIEWER = ROLE_PRESETS.find((preset) => preset.role === "reviewer");
const TESTER = ROLE_PRESETS.find((preset) => preset.role === "tester");
if (REVIEWER === undefined || TESTER === undefined) throw new Error("no role preset");

function defaultsWith(roles: AgentDefaults["roles"]): AgentDefaults {
  return { ...BUILT_IN_DEFAULTS, roles };
}

type Options = {
  value?: NewAgent;
  providers?: ProviderStatus[];
  defaults?: AgentDefaults;
  mode?: AgentFormProps["mode"];
  listModels?: AgentFormProps["listModels"];
  adopt?: boolean;
};

function lists(provider: string): Promise<ModelOptions> {
  const models = provider === "a" ? MODELS_A : provider === "b" ? MODELS_B : [];
  return Promise.resolve({ models, fromFallback: false });
}

type HarnessProps = {
  options: Options;
  listModels: AgentFormProps["listModels"];
  onChange: (value: NewAgent) => void;
};

/** The controlled form with its own state, as the wizard and Add agent have. */
function Harness(props: HarnessProps) {
  const { options, listModels, onChange } = props;
  const [value, setValue] = useState(options.value ?? { ...emptyAgent("a"), name: "impl" });
  const [adopt, setAdopt] = useState({ ...NO_ADOPT, use: options.adopt === true });
  return (
    <AgentForm
      value={value}
      providers={options.providers ?? [A, B, OFF]}
      repo={null}
      roomHasModerator={false}
      listModels={listModels}
      mode={options.mode ?? (options.adopt === true ? "add" : undefined)}
      defaults={options.defaults}
      catchUp={
        options.adopt === true
          ? { value: { kind: "none", count: 0 }, moderatorPresent: false, onChange: () => {} }
          : undefined
      }
      sessions={
        options.adopt === true
          ? {
              listSessions: () => Promise.resolve([]),
              describeSession: () => Promise.reject(new Error("unused")),
            }
          : undefined
      }
      adopt={
        options.adopt === true
          ? { roomId: "room-1", roomPath: "/repo", value: adopt, onChange: setAdopt }
          : undefined
      }
      onChange={(next) => {
        onChange(next);
        setValue(next);
      }}
    />
  );
}

function renderForm(options: Options = {}) {
  const onChange = vi.fn<(value: NewAgent) => void>();
  const listModels = vi.fn(options.listModels ?? lists);
  render(<Harness options={options} listModels={listModels} onChange={onChange} />);
  return { onChange, listModels };
}

function last(onChange: { mock: { calls: NewAgent[][] } }): NewAgent {
  const call = onChange.mock.calls.at(-1);
  if (call === undefined) throw new Error("not called");
  return call[0] as NewAgent;
}

function chooseRole(role: string): void {
  fireEvent.change(screen.getByLabelText("Role"), { target: { value: role } });
}

describe("the note of the fallback models", () => {
  test("shows when the models come from the catalog of the app", async () => {
    renderForm({ listModels: () => Promise.resolve({ models: MODELS_A, fromFallback: true }) });
    await settle();
    const note = screen.getByText(FALLBACK_MODELS_NOTE);
    expect(screen.getByLabelText("Model").getAttribute("aria-describedby")).toContain(note.id);
  });

  test("does not show for the list of the CLI", async () => {
    renderForm();
    await settle();
    expect(screen.queryByText(FALLBACK_MODELS_NOTE)).toBeNull();
  });
});

describe("the role default fill (section 9)", () => {
  test("a role preset fills the provider, the model and the effort of its default", async () => {
    const { onChange } = renderForm({
      defaults: defaultsWith({ reviewer: { provider: "b", model: "b-2", effort: "high" } }),
    });
    await settle();
    chooseRole("reviewer");
    await settle();
    expect(last(onChange)).toMatchObject({
      role: "reviewer",
      prompt: REVIEWER.prompt,
      provider: "b",
      model: "b-2",
      effort: "high",
    });
    expect((screen.getByLabelText("Provider") as HTMLSelectElement).value).toBe("b");
    expect((screen.getByLabelText("Model") as HTMLSelectElement).value).toBe("b-2");
    expect(screen.queryByText(ROLE_MODEL_GONE_NOTE)).toBeNull();
  });

  test("the model waits for the list of the new provider", async () => {
    const list = deferred<ModelOptions>();
    const { onChange } = renderForm({
      defaults: defaultsWith({ reviewer: { provider: "b", model: "b-2", effort: "high" } }),
      listModels: (id) => (id === "b" ? list.promise : lists(id)),
    });
    await settle();
    chooseRole("reviewer");
    await settle();
    expect(last(onChange)).toMatchObject({ provider: "b", model: null, effort: null });
    await settle(() => list.resolve({ models: MODELS_B, fromFallback: false }));
    expect(last(onChange)).toMatchObject({ provider: "b", model: "b-2", effort: "high" });
  });

  test("a model that the list lacks falls back to the default of the CLI, with the note", async () => {
    const { onChange } = renderForm({
      defaults: defaultsWith({ tester: { provider: null, model: "gone-model", effort: "medium" } }),
    });
    await settle();
    chooseRole("tester");
    await settle();
    expect(last(onChange)).toMatchObject({ provider: "a", model: null, effort: "medium" });
    expect(screen.getByRole("status").textContent).toBe(
      `The default of this role set the effort Medium. ${ROLE_MODEL_GONE_NOTE}`,
    );
    // A choice of the user clears the note.
    fireEvent.change(screen.getByLabelText("Model"), { target: { value: "a-1" } });
    expect(screen.queryByText(ROLE_MODEL_GONE_NOTE)).toBeNull();
  });

  test("an effort that the model lacks is dropped", async () => {
    const { onChange } = renderForm({
      defaults: defaultsWith({ tester: { provider: null, model: "a-1", effort: "high" } }),
    });
    await settle();
    chooseRole("tester");
    await settle();
    expect(last(onChange)).toMatchObject({ model: "a-1", effort: null });
  });

  test("a default with no value keeps the values of the form", async () => {
    const value = { ...emptyAgent("a"), name: "impl", model: "a-2", effort: "high" as const };
    const { onChange } = renderForm({
      value,
      defaults: defaultsWith({ tester: { provider: null, model: null, effort: null } }),
    });
    await settle();
    chooseRole("tester");
    await settle();
    expect(last(onChange)).toMatchObject({ provider: "a", model: "a-2", effort: "high" });
  });

  test("a provider that is not usable is not chosen, and a note says so", async () => {
    const { onChange } = renderForm({
      defaults: defaultsWith({ tester: { provider: "c", model: "c-1", effort: "low" } }),
    });
    await settle();
    chooseRole("tester");
    await settle();
    expect(last(onChange)).toMatchObject({ role: "tester", provider: "a", model: null });
    expect(screen.getByText(ROLE_PROVIDER_UNUSABLE_NOTE)).toBeTruthy();
  });

  test("a free-text role, a role with no default, and the Edit form fill nothing", async () => {
    const roles = { reviewer: { provider: "b", model: "b-2", effort: "high" as const } };
    const { onChange } = renderForm({ defaults: defaultsWith(roles) });
    await settle();
    chooseRole("reviewer of code");
    chooseRole("tester");
    await settle();
    expect(last(onChange)).toMatchObject({ provider: "a", model: null, effort: null });
    cleanup();
    const edit = renderForm({
      mode: "edit",
      defaults: defaultsWith(roles),
      value: { ...emptyAgent("a"), name: "impl", role: "tester" },
    });
    await settle();
    chooseRole("reviewer");
    await settle();
    expect(last(edit.onChange)).toMatchObject({ role: "reviewer", provider: "a", model: null });
  });

  test("the status line names what the fill set", async () => {
    renderForm({
      defaults: defaultsWith({ reviewer: { provider: "b", model: "b-2", effort: "high" } }),
    });
    await settle();
    chooseRole("reviewer");
    await settle();
    expect(screen.getByRole("status").textContent).toBe(
      "The default of this role set the provider Beta CLI, the model Model b-2, the effort High.",
    );
  });

  test("a model list that cannot be read says so, not that the model is gone", async () => {
    const { onChange } = renderForm({
      defaults: defaultsWith({ reviewer: { provider: "b", model: "b-2", effort: null } }),
      listModels: (id) =>
        id === "b" ? Promise.reject(new CoreError("internal", "no list")) : lists(id),
    });
    await settle();
    chooseRole("reviewer");
    await settle();
    expect(last(onChange)).toMatchObject({ provider: "b", model: null });
    expect(screen.getByRole("status").textContent).toBe(
      `The default of this role set the provider Beta CLI. ${ROLE_MODEL_UNREAD_NOTE}`,
    );
    expect(screen.queryByText(ROLE_MODEL_GONE_NOTE, { exact: false })).toBeNull();
  });

  test("a provider and a model that the user chose before the role stay", async () => {
    const { onChange } = renderForm({
      defaults: defaultsWith({ reviewer: { provider: "b", model: "b-2", effort: "high" } }),
    });
    await settle();
    fireEvent.change(screen.getByLabelText("Provider"), { target: { value: "a" } });
    await settle();
    fireEvent.change(screen.getByLabelText("Model"), { target: { value: "a-2" } });
    await settle();
    chooseRole("reviewer");
    await settle();
    expect(last(onChange)).toMatchObject({ role: "reviewer", provider: "a", model: "a-2" });
    expect(screen.queryByRole("status")).toBeNull();
  });

  test("a field that the user chose after a fill stays when the role is chosen again", async () => {
    const { onChange } = renderForm({
      defaults: defaultsWith({ reviewer: { provider: "b", model: "b-2", effort: "high" } }),
    });
    await settle();
    chooseRole("reviewer");
    await settle();
    expect(last(onChange)).toMatchObject({ provider: "b", model: "b-2", effort: "high" });
    fireEvent.change(screen.getByLabelText("Model"), { target: { value: "b-1" } });
    await settle();
    chooseRole("reviewe");
    chooseRole("reviewer");
    await settle();
    // The effort Low: b-1 has no level High, so the model change dropped it.
    expect(last(onChange)).toMatchObject({ provider: "b", model: "b-1" });
    expect(last(onChange).effort).not.toBe("high");
  });

  test("an effort chosen while the model list loads stays", async () => {
    const list = deferred<ModelOptions>();
    const { onChange } = renderForm({
      defaults: defaultsWith({ reviewer: { provider: "b", model: "b-2", effort: "high" } }),
      listModels: (id) => (id === "b" ? list.promise : lists(id)),
    });
    await settle();
    chooseRole("reviewer");
    await settle();
    fireEvent.change(screen.getByLabelText("Effort"), { target: { value: "low" } });
    await settle(() => list.resolve({ models: MODELS_B, fromFallback: false }));
    expect(last(onChange)).toMatchObject({ provider: "b", model: "b-2", effort: "low" });
  });

  test("roleFill keeps a listed model and its level, and drops the rest", () => {
    const now = { model: null, effort: null };
    expect(roleFill(MODELS_B, { model: "b-2", effort: "high" }, now)).toEqual({
      model: "b-2",
      effort: "high",
      note: null,
      set: ["model", "effort"],
    });
    expect(roleFill(MODELS_B, { model: "b-9", effort: "high" }, now)).toEqual({
      model: null,
      effort: null,
      note: ROLE_MODEL_GONE_NOTE,
      set: [],
    });
    // No list (a failed read): the model is not kept, with its own note; each level shows.
    expect(roleFill(null, { model: "b-2", effort: "high" }, now)).toEqual({
      model: null,
      effort: "high",
      note: ROLE_MODEL_UNREAD_NOTE,
      set: ["effort"],
    });
  });
});

describe("the texts of the catalog", () => {
  test("the Existing session tab shows the adopt note of the provider only when it has one", async () => {
    const noted = provider("a", {
      displayName: "Alpha CLI",
      capabilities: { ...A.capabilities, listSessions: true },
      texts: { ...A.texts, adoptNote: "Alpha trusts the folder of the session." },
    });
    renderForm({ providers: [noted, B], adopt: true });
    await settle();
    expect(screen.getByText("Alpha trusts the folder of the session.")).toBeTruthy();
    cleanup();
    renderForm({
      providers: [{ ...noted, texts: A.texts }, B],
      adopt: true,
    });
    await settle();
    expect(screen.queryByText("Alpha trusts the folder of the session.")).toBeNull();
  });

  test("other_credential has its own status text (section 6.3)", () => {
    const status = provider("a", {
      usable: false,
      credential: "other_credential",
      loginCommand: "a login",
    });
    expect(providerShortStatus(status)).toBe("credential not supported");
    expect(providerReasons(status)).toEqual([
      'The CLI uses a credential that the app does not use (an API key helper, a token or a cloud provider). Log in with your subscription. Run "a login" in a terminal, then click Refresh.',
    ]);
  });
});
