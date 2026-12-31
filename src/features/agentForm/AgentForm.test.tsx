import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { CatchUp } from "../../bindings/CatchUp";
import type { ModelOption } from "../../bindings/ModelOption";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewAgent } from "../../bindings/NewAgent";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import { CoreError } from "../../core/errors";
import { deferred, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { AgentForm, type AgentFormProps, catchUpError, effortLevelsOf } from "./AgentForm";
import { ROLE_PRESETS } from "./rolePresets";
import {
  ABOUT_HINT,
  aboutError,
  agentNameError,
  MAX_ABOUT_CHARS,
  MAX_NAME_LEN,
  trimAbout,
} from "./validate";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const READY = provider("a", { displayName: "Alpha CLI" });
const LOGIN = provider("login", {
  displayName: "Login CLI",
  credential: "login_needed",
  loginCommand: "login-cli auth login",
  usable: false,
});

const MODELS: ModelOption[] = [
  {
    id: "big",
    displayName: "Big",
    isDefault: true,
    effortLevels: ["low", "medium", "high", "max"],
  },
  { id: "two", displayName: "Two levels", isDefault: false, effortLevels: ["low", "high"] },
  { id: "flat", displayName: "Flat", isDefault: false, effortLevels: [] },
];

/** The answer of `list_models` (M4: `ModelOptions`) with these models. */
function modelOptions(models: ModelOption[]): ModelOptions {
  return { models, fromFallback: false };
}

const GIT: RepoInfo = {
  path: "/repo",
  isGit: true,
  missing: false,
  toplevel: "/repo",
  branch: "main",
  branches: ["main"],
  dirty: false,
  error: null,
};

function agent(change: Partial<NewAgent> = {}): NewAgent {
  return {
    name: "impl",
    role: "",
    about: "",
    provider: "a",
    model: null,
    effort: null,
    prompt: "",
    isModerator: false,
    worktree: false,
    permissionPreset: "full_auto",
    contextPolicy: null,
    compactThreshold: null,
    ...change,
  };
}

type Options = Partial<Omit<AgentFormProps, "onChange" | "value" | "catchUp">> & {
  value?: NewAgent;
  catchUp?: { value: CatchUp; moderatorPresent: boolean };
};

type HarnessProps = {
  options: Options;
  providers: ProviderStatus[];
  listModels: AgentFormProps["listModels"];
  onChange: (value: NewAgent) => void;
  onCatchUp: (value: CatchUp) => void;
};

/** The controlled form with its own state, like the wizard has. */
function Harness(props: HarnessProps) {
  const { options } = props;
  const [value, setValue] = useState(options.value ?? agent());
  const [catchUp, setCatchUp] = useState(options.catchUp?.value);
  return (
    <AgentForm
      value={value}
      providers={props.providers}
      repo={options.repo === undefined ? GIT : options.repo}
      roomHasModerator={options.roomHasModerator ?? false}
      listModels={props.listModels}
      takenNames={options.takenNames}
      showErrors={options.showErrors}
      catchUp={
        catchUp === undefined || options.catchUp === undefined
          ? undefined
          : {
              value: catchUp,
              moderatorPresent: options.catchUp.moderatorPresent,
              onChange: (next) => {
                props.onCatchUp(next);
                setCatchUp(next);
              },
            }
      }
      onChange={(next) => {
        props.onChange(next);
        setValue(next);
      }}
    />
  );
}

function renderForm(options: Options = {}) {
  const onChange = vi.fn<(value: NewAgent) => void>();
  const onCatchUp = vi.fn<(value: CatchUp) => void>();
  const listModels = vi.fn(options.listModels ?? (() => Promise.resolve(modelOptions(MODELS))));
  const view = render(
    <Harness
      options={options}
      providers={options.providers ?? [READY, LOGIN]}
      listModels={listModels}
      onChange={onChange}
      onCatchUp={onCatchUp}
    />,
  );
  return { ...view, onChange, onCatchUp, listModels };
}

function field(label: string): HTMLInputElement {
  const element = screen.getByLabelText(label);
  if (!(element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement)) {
    throw new Error(`${label} is not a text field`);
  }
  return element as HTMLInputElement;
}

function select(label: string): HTMLSelectElement {
  const element = screen.getByLabelText(label);
  if (!(element instanceof HTMLSelectElement)) throw new Error(`${label} is not a select`);
  return element;
}

function lastValue(onChange: ReturnType<typeof renderForm>["onChange"]): NewAgent {
  const call = onChange.mock.calls.at(-1);
  if (call === undefined) throw new Error("onChange was not called");
  return call[0];
}

describe("the name rules", () => {
  test.each([
    ["", "Enter a name."],
    ["Impl", `Use 1 to ${MAX_NAME_LEN} lowercase letters, digits and hyphens.`],
    ["has space", `Use 1 to ${MAX_NAME_LEN} lowercase letters, digits and hyphens.`],
    [
      "a".repeat(MAX_NAME_LEN + 1),
      `Use 1 to ${MAX_NAME_LEN} lowercase letters, digits and hyphens.`,
    ],
    ["all", 'The name "all" is reserved.'],
    ["human", 'The name "human" is reserved.'],
    ["reviewer", 'Another agent has the name "reviewer".'],
  ])("the name %j gives an error after the user leaves the field", async (name, text) => {
    renderForm({ takenNames: ["reviewer"] });
    await settle();
    fireEvent.change(field("Name"), { target: { value: name } });
    expect(screen.queryByText(text)).toBeNull();
    fireEvent.blur(field("Name"));
    expect(screen.getByText(text)).toBeTruthy();
    expect(field("Name").getAttribute("aria-invalid")).toBe("true");
  });

  test("a valid name has no error", async () => {
    renderForm({ takenNames: ["reviewer"], showErrors: true });
    await settle();
    fireEvent.change(field("Name"), { target: { value: "impl-2" } });
    expect(field("Name").getAttribute("aria-invalid")).toBe("false");
    expect(agentNameError("a".repeat(MAX_NAME_LEN))).toBeNull();
  });

  test("showErrors shows each error with no blur", async () => {
    renderForm({ value: agent({ name: "", provider: "" }), showErrors: true });
    await settle();
    expect(screen.getByText("Enter a name.")).toBeTruthy();
    expect(screen.getByText("Choose a provider.")).toBeTruthy();
  });
});

describe("the provider", () => {
  test("each provider shows its status, and an unusable one is disabled", async () => {
    renderForm();
    await settle();
    const options = within(select("Provider")).getAllByRole("option");
    const login = options.find((option) => option.textContent?.startsWith("Login CLI"));
    expect(login?.textContent).toBe("Login CLI (login needed)");
    expect((login as HTMLOptionElement).disabled).toBe(true);
  });

  test("an unusable provider of a template shows why", async () => {
    const listModels = vi.fn(() => Promise.resolve(modelOptions(MODELS)));
    renderForm({ value: agent({ provider: "login" }), listModels, showErrors: true });
    await settle();
    expect(screen.getByText("Login CLI is not usable.")).toBeTruthy();
    expect(screen.getByText(/The login must be renewed/)).toBeTruthy();
    // No model list for a provider that cannot run.
    expect(listModels).not.toHaveBeenCalled();
  });
});

describe("the model and the effort", () => {
  test("the model select has Default of the CLI first, then the models of the provider", async () => {
    const { listModels } = renderForm();
    await settle();
    expect(listModels).toHaveBeenCalledWith("a", false);
    const options = within(select("Model")).getAllByRole("option");
    expect(options.map((option) => option.textContent)).toEqual([
      "Default of the CLI",
      "Big (default)",
      "Two levels",
      "Flat",
    ]);
    expect(select("Model").value).toBe("");
  });

  test("the effort control shows only the levels of the model", async () => {
    const { onChange } = renderForm();
    await settle();
    const options = () => within(select("Effort")).getAllByRole("option");
    // Default of the CLI: the levels of the default model.
    expect(options()).toHaveLength(5);

    fireEvent.change(select("Model"), { target: { value: "two" } });
    expect(lastValue(onChange).model).toBe("two");
    expect(options().map((option) => option.textContent)).toEqual(["Default", "Low", "High"]);
    expect(select("Effort").value).toBe("");

    fireEvent.change(select("Effort"), { target: { value: "high" } });
    expect(lastValue(onChange).effort).toBe("high");
  });

  test("a model with no effort setting disables the control and clears the effort", async () => {
    const { onChange } = renderForm({ value: agent({ effort: "medium" }) });
    await settle();
    fireEvent.change(select("Model"), { target: { value: "flat" } });
    expect(lastValue(onChange)).toMatchObject({ model: "flat", effort: null });
    const effort = select("Effort");
    expect(effort.disabled).toBe(true);
    const hint = screen.getByText("This model has no effort setting.");
    expect(effort.getAttribute("aria-describedby")).toBe(hint.id);
  });

  test("an effort that the model of a template does not have goes back to the default", async () => {
    const { onChange } = renderForm({ value: agent({ model: "two", effort: "medium" }) });
    await settle();
    expect(lastValue(onChange)).toMatchObject({ model: "two", effort: null });
  });

  test("a listModels failure shows its message and keeps Default of the CLI", async () => {
    renderForm({
      listModels: () => Promise.reject(new CoreError("unavailable", "the CLI did not answer")),
    });
    await settle();
    expect(screen.getByRole("alert").textContent).toBe(
      "The models could not be read: the CLI did not answer",
    );
    const options = within(select("Model")).getAllByRole("option");
    expect(options.map((option) => option.textContent)).toEqual(["Default of the CLI"]);
    expect(select("Model").value).toBe("");
  });

  test("Refresh models reads the list again", async () => {
    const { listModels } = renderForm();
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Refresh models" }));
    await settle();
    expect(listModels).toHaveBeenLastCalledWith("a", true);
  });

  test("an answer for a provider that is no longer chosen is dropped", async () => {
    const first = deferred<ModelOptions>();
    const B = provider("b", { displayName: "Beta CLI" });
    const listModels = vi.fn((id: string) =>
      id === "a" ? first.promise : Promise.resolve(modelOptions([MODELS[1] as ModelOption])),
    );
    renderForm({ providers: [READY, B], listModels });
    await settle();
    fireEvent.change(select("Provider"), { target: { value: "b" } });
    await settle();
    await settle(() => first.resolve(modelOptions(MODELS)));
    const options = within(select("Model")).getAllByRole("option");
    expect(options.map((option) => option.textContent)).toEqual([
      "Default of the CLI",
      "Two levels",
    ]);
  });

  test("a model of a template that is not in the list stays", async () => {
    renderForm({ value: agent({ model: "old-model" }) });
    await settle();
    expect(select("Model").value).toBe("old-model");
    expect(screen.getByRole("option", { name: "old-model (not in the list)" })).toBeTruthy();
  });
});

describe("the role", () => {
  test("a preset role fills its default prompt", async () => {
    const { onChange } = renderForm();
    await settle();
    fireEvent.change(field("Role"), { target: { value: "reviewer" } });
    const reviewer = ROLE_PRESETS.find((preset) => preset.role === "reviewer");
    expect(lastValue(onChange)).toMatchObject({ role: "reviewer", prompt: reviewer?.prompt });
    // A second preset replaces a default prompt.
    fireEvent.change(field("Role"), { target: { value: "tester" } });
    const tester = ROLE_PRESETS.find((preset) => preset.role === "tester");
    expect(lastValue(onChange).prompt).toBe(tester?.prompt);
  });

  test("a preset keeps a prompt that the user wrote", async () => {
    const { onChange } = renderForm({ value: agent({ prompt: "My own text." }) });
    await settle();
    fireEvent.change(field("Role"), { target: { value: "reviewer" } });
    expect(lastValue(onChange)).toMatchObject({ role: "reviewer", prompt: "My own text." });
  });

  test("the role presets are the nine of PRD 11.6", () => {
    expect(ROLE_PRESETS.map((preset) => preset.role)).toEqual([
      "moderator",
      "planner",
      "implementer",
      "reviewer",
      "tester",
      "validator",
      "debugger",
      "researcher",
      "writer",
    ]);
  });

  test("each role preset has a prompt and a description that are not empty", () => {
    for (const preset of ROLE_PRESETS) {
      expect(preset.prompt.trim(), `prompt of ${preset.role}`).not.toBe("");
      expect(preset.about.trim(), `description of ${preset.role}`).not.toBe("");
    }
  });

  test("the new role presets fill their prompt and description (issue #663)", async () => {
    const { onChange } = renderForm();
    await settle();
    for (const role of ["planner", "validator", "debugger", "writer"]) {
      const preset = ROLE_PRESETS.find((item) => item.role === role);
      if (preset === undefined) throw new Error(`no preset ${role}`);
      fireEvent.change(field("Role"), { target: { value: role } });
      expect(lastValue(onChange)).toMatchObject({
        role,
        prompt: preset.prompt,
        about: preset.about,
      });
    }
  });
});

describe("the moderator", () => {
  // M5 (docs/design-m5.md, section 15): the moderator has its own dialog. The
  // agent form has no Moderator check box, also with a moderator in the room
  // and in Add agent.
  test("the form has no Moderator check box", async () => {
    renderForm({
      roomHasModerator: true,
      catchUp: { value: { kind: "none", count: 0 }, moderatorPresent: true },
    });
    await settle();
    expect(screen.queryByRole("checkbox", { name: "Moderator" })).toBeNull();
    expect(screen.queryByRole("group", { name: "Move the moderator role" })).toBeNull();
  });
});

describe("the worktree toggle", () => {
  test("it is enabled with a git repository", async () => {
    const { onChange } = renderForm({ repo: GIT });
    await settle();
    const toggle = screen.getByRole("checkbox", { name: "Own git worktree" }) as HTMLInputElement;
    expect(toggle.disabled).toBe(false);
    fireEvent.click(toggle);
    expect(lastValue(onChange).worktree).toBe(true);
  });

  test.each([
    ["no repository", null, "Check the repository path first."],
    [
      "a folder that is not a git repository",
      { ...GIT, isGit: false, toplevel: null, branch: null, branches: [] },
      "The repository path is not a git repository.",
    ],
    [
      // The members panel uses the form too, and the path of a room cannot change.
      "a folder that does not exist",
      { ...GIT, isGit: false, missing: true, toplevel: null, branch: null, branches: [] },
      "The folder of the repository path does not exist.",
    ],
  ])("it is disabled with %s", async (_name, repo, hint) => {
    renderForm({ repo });
    await settle();
    const toggle = screen.getByRole("checkbox", { name: "Own git worktree" }) as HTMLInputElement;
    expect(toggle.disabled).toBe(true);
    expect(screen.getByText(hint)).toBeTruthy();
  });

  test("a worktree from a template with no check of the path can be turned off, and shows no error", async () => {
    const { onChange } = renderForm({
      repo: null,
      value: agent({ worktree: true }),
      showErrors: true,
    });
    await settle();
    expect(screen.queryByText(/turn off the worktree/i)).toBeNull();
    const toggle = screen.getByRole("checkbox", { name: "Own git worktree" }) as HTMLInputElement;
    expect(toggle.disabled).toBe(false);
    fireEvent.click(toggle);
    expect(lastValue(onChange).worktree).toBe(false);
  });
});

describe("the permission preset", () => {
  test("an agent on Full auto shows the preset with the badge", async () => {
    renderForm();
    await settle();
    const preset = select("Permission preset");
    expect(preset.disabled).toBe(false);
    expect(preset.value).toBe("full_auto");
    expect(screen.getByText("Full auto: this agent runs commands without asking")).toBeTruthy();
  });

  test("the form has no launch environment select", async () => {
    renderForm();
    await settle();
    expect(screen.queryByLabelText(/launch environment/i)).toBeNull();
  });
});

describe("the catch-up of Add agent", () => {
  test("the wizard form has no catch-up part", async () => {
    renderForm();
    await settle();
    expect(screen.queryByRole("group", { name: "Catch-up" })).toBeNull();
  });

  test("the summary needs a moderator, and the count has a range", async () => {
    const { onCatchUp } = renderForm({
      catchUp: { value: { kind: "none", count: 0 }, moderatorPresent: false },
    });
    await settle();
    const group = screen.getByRole("group", { name: "Catch-up" });
    const summary = within(group).getByLabelText(
      "A summary from the moderator",
    ) as HTMLInputElement;
    expect(summary.disabled).toBe(true);

    fireEvent.click(within(group).getByLabelText("The last messages"));
    expect(onCatchUp).toHaveBeenLastCalledWith({ kind: "last_messages", count: 20 });
    const count = within(group).getByLabelText("Count of messages");
    fireEvent.change(count, { target: { value: "51" } });
    fireEvent.blur(count);
    expect(within(group).getByText("Enter a count from 1 to 50.")).toBeTruthy();
    fireEvent.change(count, { target: { value: "5" } });
    expect(onCatchUp).toHaveBeenLastCalledWith({ kind: "last_messages", count: 5 });
    expect(within(group).queryByText("Enter a count from 1 to 50.")).toBeNull();
  });

  test("catchUpError checks each kind", () => {
    expect(catchUpError({ kind: "none", count: 0 }, false)).toBeNull();
    expect(catchUpError({ kind: "last_messages", count: 0 }, false)).not.toBeNull();
    expect(catchUpError({ kind: "last_messages", count: 50 }, false)).toBeNull();
    expect(catchUpError({ kind: "moderator_summary", count: 0 }, false)).not.toBeNull();
    expect(catchUpError({ kind: "moderator_summary", count: 0 }, true)).toBeNull();
  });
});

test("effortLevelsOf knows the levels only from the list", () => {
  expect(effortLevelsOf(null, null)).toBeNull();
  expect(effortLevelsOf(MODELS, null)).toEqual(["low", "medium", "high", "max"]);
  expect(effortLevelsOf(MODELS, "flat")).toEqual([]);
  expect(effortLevelsOf(MODELS, "unknown")).toBeNull();
});

describe("the description of the agent (issue #428)", () => {
  test("the field has its label and its hint, and sends the text as typed", async () => {
    const { onChange } = renderForm();
    await settle();
    const box = field("About this agent");
    expect(box instanceof HTMLTextAreaElement).toBe(true);
    const hint = screen.getByText(ABOUT_HINT);
    expect(hint.textContent).toBe(
      "The other agents see this text. Write what this agent does, in one to three sentences.",
    );
    expect(box.getAttribute("aria-describedby")?.split(" ")).toContain(hint.id);
    fireEvent.change(box, { target: { value: "Reviews each change.\nDoes not write code." } });
    expect(onChange.mock.lastCall?.[0].about).toBe("Reviews each change.\nDoes not write code.");
    expect(box.getAttribute("aria-invalid")).toBe("false");
  });

  test("a text over the limit shows the limit message at once; the limit counts characters", async () => {
    renderForm();
    await settle();
    const box = field("About this agent");
    // At the limit, in characters: each "é" is two bytes in UTF-8, and each
    // emoji two UTF-16 units.
    fireEvent.change(box, { target: { value: `${"é".repeat(MAX_ABOUT_CHARS - 1)}😀` } });
    expect(screen.queryByText(/The limit is 300\./)).toBeNull();
    fireEvent.change(box, { target: { value: "é".repeat(MAX_ABOUT_CHARS + 1) } });
    const error = screen.getByText("The text has 301 characters. The limit is 300.");
    expect(error.classList.contains("field-error")).toBe(true);
    expect(box.getAttribute("aria-invalid")).toBe("true");
    expect(box.getAttribute("aria-describedby")?.split(" ")).toContain(error.id);
    expect(aboutError("x".repeat(MAX_ABOUT_CHARS))).toBeNull();
    expect(MAX_ABOUT_CHARS).toBe(300);
  });

  test("the limit counts the trimmed text, as the core does (review of PR #430)", async () => {
    renderForm();
    await settle();
    const box = field("About this agent");
    // 300 characters and white space at the ends: the core stores 300.
    fireEvent.change(box, { target: { value: ` \n${"é".repeat(MAX_ABOUT_CHARS)}\r\n\t ` } });
    expect(screen.queryByText(/The limit is 300\./)).toBeNull();
    expect(box.getAttribute("aria-invalid")).toBe("false");
    // The trim of the core is `str::trim` of Rust: U+0085 and U+3000 are
    // white space, U+FEFF is not.
    expect(trimAbout("\u0085\u3000 Writes code.\u2028")).toBe("Writes code.");
    expect(trimAbout("\ufeffWrites code.")).toBe("\ufeffWrites code.");
    expect(aboutError(`\u0085${"x".repeat(MAX_ABOUT_CHARS)}`)).toBeNull();
    expect(aboutError(`\ufeff${"x".repeat(MAX_ABOUT_CHARS)}`)).toBe(
      "The text has 301 characters. The limit is 300.",
    );
  });

  test("a preset role fills its default description, but never a text of the user", async () => {
    const { onChange } = renderForm();
    await settle();
    const reviewer = ROLE_PRESETS.find((preset) => preset.role === "reviewer");
    const tester = ROLE_PRESETS.find((preset) => preset.role === "tester");
    fireEvent.change(field("Role"), { target: { value: "reviewer" } });
    expect(field("About this agent").value).toBe(reviewer?.about);
    // A new preset replaces a default description.
    fireEvent.change(field("Role"), { target: { value: "tester" } });
    expect(field("About this agent").value).toBe(tester?.about);
    // A text of the user stays.
    fireEvent.change(field("About this agent"), { target: { value: "Owns the parser." } });
    fireEvent.change(field("Role"), { target: { value: "reviewer" } });
    expect(onChange.mock.lastCall?.[0].about).toBe("Owns the parser.");
    // Each preset has a description within the limit, in the third person.
    for (const preset of ROLE_PRESETS) {
      expect(preset.about.length).toBeGreaterThan(0);
      expect(aboutError(preset.about)).toBeNull();
      expect(preset.about.startsWith("You ")).toBe(false);
    }
  });
});
