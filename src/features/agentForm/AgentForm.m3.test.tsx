// The M3 parts of the agent form (docs/design-m3.md, sections 9, 10.1, 12,
// 13.4 and 13.5): the preset, the context policy and threshold, the
// defaults, edit mode with the rules, and the Existing session tab.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ApprovalRuleView } from "../../bindings/ApprovalRuleView";
import type { NewAgent } from "../../bindings/NewAgent";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { SessionOption } from "../../bindings/SessionOption";
import { CoreError } from "../../core/errors";
import { deferred, member, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  agentOfMember,
  BUILT_IN_DEFAULTS,
  THRESHOLD_MAX,
  THRESHOLD_MIN,
  thresholdError,
} from "../members/agentSettings";
import { FULL_AUTO_WARNING } from "../members/PresetWarningBadge";
import { emptyAgent } from "../wizard/draft";
import {
  type AdoptDraft,
  AgentForm,
  type AgentFormProps,
  adoptError,
  adoptOf,
  NO_ADOPT,
  type RulesApi,
  type SessionsApi,
} from "./AgentForm";
import { POLICY_TEXT, withModerator } from "./context";
import { agentErrors, editErrors } from "./validate";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const ROOM_PATH = "/repo";
// The texts of the catalog (docs/design-m4.md, section 5.5): fake texts, so
// that the test does not depend on the catalog of the app.
const TEXTS_A: ProviderStatus["texts"] = {
  presetHelp: {
    ask: "Alpha asks before each edit and each command.",
    edit_worktree:
      "Edits in the working folder run with no request. Each git commit asks. Alpha asks before other commands.",
    full_auto: "Alpha asks for nothing.",
  },
  settingsNote: "Allow rules in your Alpha settings also apply.",
  adoptNote: "Alpha marks the folder of the session as trusted.",
  approvalNote: null,
};
const TEXTS_B: ProviderStatus["texts"] = {
  presetHelp: {
    ask: "Beta asks before each edit.",
    edit_worktree: "Beta runs commands in its sandbox.",
  },
  settingsNote: null,
  adoptNote: null,
  approvalNote: null,
};
const LISTS = provider("a", {
  displayName: "Alpha CLI",
  capabilities: { ...provider("a").capabilities, listSessions: true },
  texts: TEXTS_A,
});
const NO_LIST = provider("b", { displayName: "Beta CLI", texts: TEXTS_B });

const GIT: RepoInfo = {
  path: ROOM_PATH,
  isGit: true,
  missing: false,
  toplevel: ROOM_PATH,
  branch: "main",
  branches: ["main"],
  dirty: false,
  error: null,
};

const SESSION: SessionOption = {
  id: "s-1",
  firstPrompt: "<b>Fix the parser</b>",
  cwd: ROOM_PATH,
  lastActive: 1_700_000_000_000,
};
const OTHER: SessionOption = { id: "s-2", firstPrompt: "Other", cwd: "/elsewhere", lastActive: 1 };

const RULE: ApprovalRuleView = {
  id: "r-1",
  memberId: "m-1",
  tool: "Bash",
  input: '{"command":"cargo test"}',
  createdAt: 1,
  kind: "exact",
  starts: [],
  unsandboxed: false,
};

type Options = {
  value?: NewAgent;
  mode?: AgentFormProps["mode"];
  defaults?: AgentDefaults;
  providers?: ProviderStatus[];
  roomHasModerator?: boolean;
  showErrors?: boolean;
  sessions?: Partial<SessionsApi>;
  adopt?: boolean;
  rules?: Partial<RulesApi>;
  memberId?: string;
  listModels?: AgentFormProps["listModels"];
};

type HarnessProps = {
  options: Options;
  sessions: SessionsApi;
  rules: RulesApi;
  onChange: (value: NewAgent) => void;
  onAdopt: (value: AdoptDraft) => void;
};

/** The controlled form with its own state, like Add agent and the Edit dialog have. */
function Harness(props: HarnessProps) {
  const { options, sessions, rules, onChange, onAdopt } = props;
  const [value, setValue] = useState(options.value ?? { ...emptyAgent("a"), name: "impl" });
  const [adopt, setAdopt] = useState<AdoptDraft>(NO_ADOPT);
  return (
    <AgentForm
      value={value}
      providers={options.providers ?? [LISTS, NO_LIST]}
      repo={GIT}
      roomHasModerator={options.roomHasModerator ?? false}
      listModels={
        options.listModels ?? (() => Promise.resolve({ models: [], fromFallback: false }))
      }
      mode={options.mode}
      defaults={options.defaults}
      showErrors={options.showErrors}
      catchUp={
        options.mode === "add"
          ? { value: { kind: "none", count: 0 }, moderatorPresent: false, onChange: () => {} }
          : undefined
      }
      sessions={options.adopt === true ? sessions : undefined}
      adopt={
        options.adopt === true
          ? {
              roomId: "room-1",
              roomPath: ROOM_PATH,
              value: adopt,
              onChange: (next) => {
                onAdopt(next);
                setAdopt(next);
              },
            }
          : undefined
      }
      rules={options.mode === "edit" ? rules : undefined}
      memberId={options.memberId}
      onChange={(next) => {
        onChange(next);
        setValue(next);
      }}
    />
  );
}

function renderForm(options: Options = {}) {
  const onChange = vi.fn<(value: NewAgent) => void>();
  const onAdopt = vi.fn<(value: AdoptDraft) => void>();
  const sessions = {
    listSessions: vi.fn(options.sessions?.listSessions ?? (() => Promise.resolve([SESSION]))),
    describeSession: vi.fn(options.sessions?.describeSession ?? (() => Promise.resolve(OTHER))),
  };
  const rules = {
    listRules: vi.fn(options.rules?.listRules ?? (() => Promise.resolve([RULE]))),
    revokeRule: vi.fn(options.rules?.revokeRule ?? (() => Promise.resolve())),
  };

  const view = render(
    <Harness
      options={options}
      sessions={sessions}
      rules={rules}
      onChange={onChange}
      onAdopt={onAdopt}
    />,
  );
  return { ...view, onChange, onAdopt, sessions, rules };
}

function lastOf<T>(fn: { mock: { calls: T[][] } }): T {
  const call = fn.mock.calls.at(-1);
  if (call === undefined) throw new Error("not called");
  return call[0] as T;
}

function control<T extends HTMLElement>(label: string | RegExp): T {
  return screen.getByLabelText(label) as T;
}

describe("the permission preset", () => {
  test("the select has the three presets, and a new agent has the default", async () => {
    renderForm();
    await settle();
    const preset = control<HTMLSelectElement>("Permission preset");
    expect([...preset.options].map((option) => option.textContent)).toEqual([
      "Ask",
      "Edit in worktree",
      "Full auto",
    ]);
    expect(preset.value).toBe(BUILT_IN_DEFAULTS.permissionPreset);
    expect(screen.queryByText("Full auto: this agent runs commands without asking")).toBeNull();
  });

  test("each preset shows the help of the chosen provider, and its settings note", async () => {
    renderForm();
    await settle();
    expect(screen.getByText(TEXTS_A.presetHelp.edit_worktree ?? "")).toBeTruthy();
    expect(screen.getByText(TEXTS_A.settingsNote ?? "")).toBeTruthy();
    // Not the texts of the other provider.
    expect(screen.queryByText(TEXTS_B.presetHelp.edit_worktree ?? "")).toBeNull();
    fireEvent.change(control("Permission preset"), { target: { value: "ask" } });
    await settle();
    expect(screen.getByText(TEXTS_A.presetHelp.ask ?? "")).toBeTruthy();
    expect(screen.getByText(TEXTS_A.settingsNote ?? "")).toBeTruthy();
    // Full auto: the allow rules do not matter, so the note goes.
    fireEvent.change(control("Permission preset"), { target: { value: "full_auto" } });
    await settle();
    expect(screen.getByText(TEXTS_A.presetHelp.full_auto ?? "")).toBeTruthy();
    expect(screen.queryByText(TEXTS_A.settingsNote ?? "")).toBeNull();
  });

  test("the other provider shows its own help, with no settings note", async () => {
    renderForm({ value: { ...emptyAgent("b"), name: "impl" } });
    await settle();
    expect(screen.getByText(TEXTS_B.presetHelp.edit_worktree ?? "")).toBeTruthy();
    expect(screen.queryByText(TEXTS_A.settingsNote ?? "")).toBeNull();
  });

  test("with no provider chosen, the help of each provider shows", async () => {
    renderForm({ value: { ...emptyAgent(""), name: "impl" } });
    await settle();
    expect(screen.getByText(TEXTS_A.presetHelp.edit_worktree ?? "")).toBeTruthy();
    expect(screen.getByText(TEXTS_B.presetHelp.edit_worktree ?? "")).toBeTruthy();
    expect(screen.getByText(TEXTS_A.settingsNote ?? "")).toBeTruthy();
  });

  test("Full auto shows the badge and its warning", async () => {
    const { onChange } = renderForm();
    await settle();
    fireEvent.change(control("Permission preset"), { target: { value: "full_auto" } });
    await settle();
    expect(lastOf(onChange).permissionPreset).toBe("full_auto");
    expect(screen.getByText("Full auto: this agent runs commands without asking")).toBeTruthy();
    expect(screen.getByText(FULL_AUTO_WARNING)).toBeTruthy();
  });
});

describe("the context policy and the threshold", () => {
  test("a new agent has the policy and the threshold of the defaults", async () => {
    const defaults: AgentDefaults = { ...BUILT_IN_DEFAULTS, workerPolicy: "manual" };
    renderForm({ defaults, value: { ...emptyAgent("a", defaults), name: "x" } });
    await settle();
    expect(control<HTMLSelectElement>("When the context is full").value).toBe("manual");
    expect(screen.getByText(POLICY_TEXT.manual.hint)).toBeTruthy();
    expect(control<HTMLInputElement>("Threshold (percent)").value).toBe(
      String(BUILT_IN_DEFAULTS.compactThreshold),
    );
  });

  test("a threshold out of the range shows an error after the blur", async () => {
    const { onChange } = renderForm();
    await settle();
    const field = control<HTMLInputElement>("Threshold (percent)");
    fireEvent.change(field, { target: { value: String(THRESHOLD_MAX + 1) } });
    expect(screen.queryByText(/Enter a whole number from/)).toBeNull();
    fireEvent.blur(field);
    await settle();
    expect(
      screen.getByText(`Enter a whole number from ${THRESHOLD_MIN} to ${THRESHOLD_MAX} (percent).`),
    ).toBeTruthy();
    expect(field.getAttribute("aria-invalid")).toBe("true");
    fireEvent.change(field, { target: { value: "" } });
    expect(Number.isNaN(lastOf(onChange).compactThreshold)).toBe(true);
    fireEvent.change(field, { target: { value: "80" } });
    expect(lastOf(onChange).compactThreshold).toBe(80);
  });

  test("thresholdError and agentErrors check the range", () => {
    expect(thresholdError(THRESHOLD_MIN)).toBeNull();
    expect(thresholdError(THRESHOLD_MAX)).toBeNull();
    expect(thresholdError(THRESHOLD_MIN - 1)).not.toBeNull();
    expect(thresholdError(70.5)).not.toBeNull();
    expect(thresholdError(Number.NaN)).not.toBeNull();
    const agent = { ...emptyAgent("a"), name: "x", compactThreshold: 99 };
    expect(agentErrors(agent, [LISTS], GIT).threshold).toBeDefined();
    expect(agentErrors({ ...agent, compactThreshold: null }, [LISTS], GIT)).toEqual({});
  });

  test("withModerator keeps a policy that is not set, and moves a default one", () => {
    const agent = { ...emptyAgent("a"), contextPolicy: null };
    expect(withModerator(agent, true, BUILT_IN_DEFAULTS).contextPolicy).toBeNull();
    const set = { ...agent, contextPolicy: BUILT_IN_DEFAULTS.workerPolicy };
    expect(withModerator(set, true, BUILT_IN_DEFAULTS).contextPolicy).toBe(
      BUILT_IN_DEFAULTS.moderatorPolicy,
    );
  });
});

describe("the defaults of a new agent", () => {
  test("emptyAgent takes each default, and the worktree only with git", () => {
    const defaults: AgentDefaults = {
      permissionPreset: "ask",
      workerPolicy: "restart",
      moderatorPolicy: "manual",
      compactThreshold: 60,
      worktree: true,
      roles: {},
    };
    expect(emptyAgent("a", defaults, true)).toMatchObject({
      permissionPreset: "ask",
      contextPolicy: null,
      compactThreshold: 60,
      worktree: true,
    });
    // With no defaults: the built-in defaults, never Full auto.
    expect(emptyAgent().permissionPreset).toBe("edit_worktree");
    expect(emptyAgent().permissionPreset).toBe(BUILT_IN_DEFAULTS.permissionPreset);
    expect(emptyAgent("a", defaults, false).worktree).toBe(false);
    expect(emptyAgent("a", { ...defaults, worktree: false }, true).worktree).toBe(false);
  });
});

describe("edit mode", () => {
  const edited = agentOfMember(
    member("m-1", { name: "impl", provider: "a", permissionPreset: "full_auto" }),
    "Write code.",
  );

  test("the name, the provider and the worktree are read-only", async () => {
    renderForm({ mode: "edit", value: edited, memberId: "m-1" });
    await settle();
    expect(control<HTMLInputElement>("Name").readOnly).toBe(true);
    expect(control<HTMLSelectElement>("Provider").disabled).toBe(true);
    // M5 (docs/design-m5.md, section 15): the form has no Moderator check box.
    expect(screen.queryByLabelText("Moderator")).toBeNull();
    expect(control<HTMLInputElement>("Own git worktree").disabled).toBe(true);
    expect(control<HTMLTextAreaElement>("Prompt").value).toBe("Write code.");
    expect(screen.getAllByText("Applies at the next turn.").length).toBeGreaterThanOrEqual(5);
    expect(screen.getAllByText("Applies at once.").length).toBe(2);
    expect(screen.queryByText("Catch-up")).toBeNull();
  });

  test("a change from Full auto says that the process can restart", async () => {
    renderForm({ mode: "edit", value: edited, memberId: "m-1" });
    await settle();
    expect(screen.queryByText(/can restart the process/)).toBeNull();
    fireEvent.change(control("Permission preset"), { target: { value: "edit_worktree" } });
    expect(screen.getByText(/can restart the process of the agent/)).toBeTruthy();
    fireEvent.change(control("Permission preset"), { target: { value: "full_auto" } });
    expect(screen.queryByText(/can restart the process/)).toBeNull();
  });

  test("an unusable provider is no error in edit mode", () => {
    const logout = provider("a", { usable: false, credential: "login_needed" });
    expect(agentErrors(edited, [logout], null).provider).toBeDefined();
    expect(editErrors(edited)).toEqual({});
  });

  test("the rules list shows each rule as text, and Remove revokes it and reads again", async () => {
    let list = [RULE];
    const { rules } = renderForm({
      mode: "edit",
      value: edited,
      memberId: "m-1",
      rules: {
        listRules: () => Promise.resolve(list),
        revokeRule: () => {
          list = [];
          return Promise.resolve();
        },
      },
    });
    await settle();
    expect(rules.listRules).toHaveBeenCalledWith("m-1");
    const section = screen.getByRole("region", { name: "Always allow rules" });
    expect(within(section).getByText(RULE.input)).toBeTruthy();
    fireEvent.click(
      within(section).getByRole("button", { name: "Remove the rule for Bash: Exact input only" }),
    );
    await settle();
    // The confirmation takes the focus on Cancel; Cancel removes nothing.
    const cancel = within(section).getByRole("button", { name: "Cancel" });
    expect(document.activeElement).toBe(cancel);
    fireEvent.click(cancel);
    await settle();
    expect(rules.revokeRule).not.toHaveBeenCalled();
    // The focus goes back to Remove.
    expect(document.activeElement).toBe(
      within(section).getByRole("button", { name: "Remove the rule for Bash: Exact input only" }),
    );
    fireEvent.click(
      within(section).getByRole("button", { name: "Remove the rule for Bash: Exact input only" }),
    );
    await settle(() =>
      fireEvent.click(within(section).getByRole("button", { name: "Remove rule" })),
    );
    expect(rules.revokeRule).toHaveBeenCalledWith("r-1");
    expect(rules.listRules).toHaveBeenCalledTimes(2);
    expect(within(section).getByText("This agent has no Always allow rule.")).toBeTruthy();
  });

  // #499 (docs/design-always-allow.md, section 11): each rule shows its kind
  // and its words.
  test("the rules list shows the kind and the words of each rule", async () => {
    const prefix: ApprovalRuleView = {
      ...RULE,
      id: "r-2",
      tool: "commandExecution",
      input: '{"command":"/bin/zsh -lc \'git commit -m x\'"}',
      kind: "prefix",
      starts: [["git", "commit"]],
      unsandboxed: true,
    };
    const chain: ApprovalRuleView = {
      ...RULE,
      id: "r-3",
      kind: "prefix",
      starts: [["git", "add"], ["ls"]],
    };
    renderForm({
      mode: "edit",
      value: edited,
      memberId: "m-1",
      rules: {
        listRules: () => Promise.resolve([RULE, prefix, chain]),
        revokeRule: () => Promise.resolve(),
      },
    });
    await settle();
    const section = screen.getByRole("region", { name: "Always allow rules" });
    const items = within(section).getAllByRole("listitem");
    expect(items[0]?.textContent).toContain("Exact input only");
    expect(items[1]?.textContent).toContain("Each command that starts with: git commit");
    expect(items[1]?.textContent).toContain("These commands run with no sandbox.");
    expect(items[2]?.textContent).toContain("Each command that starts with one of: git add, ls");
    expect(items[2]?.textContent).not.toContain("no sandbox");
    expect(
      within(section).getByRole("button", {
        name: "Remove the rule for commandExecution: Each command that starts with: git commit",
      }),
    ).toBeTruthy();
  });

  test("a failed read and a failed Remove show the error of the core", async () => {
    let fail = true;
    renderForm({
      mode: "edit",
      value: edited,
      memberId: "m-1",
      rules: {
        listRules: () =>
          fail ? Promise.reject(new CoreError("io", "store busy")) : Promise.resolve([RULE]),
        revokeRule: () => Promise.reject(new CoreError("not_found", "no rule r-1")),
      },
    });
    await settle();
    expect(screen.getByText("The rules could not be read: store busy")).toBeTruthy();
    fail = false;
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Read again" })));
    fireEvent.click(
      screen.getByRole("button", { name: "Remove the rule for Bash: Exact input only" }),
    );
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Remove rule" })));
    expect(screen.getByText("The rule was not removed: no rule r-1")).toBeTruthy();
  });
});

describe("the Existing session tab of Add agent", () => {
  async function openExisting(options: Options = {}) {
    const view = renderForm({ mode: "add", adopt: true, ...options });
    await settle();
    await settle(() => fireEvent.click(screen.getByLabelText("Existing session")));
    return view;
  }

  test("the wizard and the Edit dialog have no session tab", async () => {
    renderForm();
    await settle();
    expect(screen.queryByLabelText("Existing session")).toBeNull();
  });

  test("the tab turns the worktree off and locks it", async () => {
    const value = { ...emptyAgent("a", BUILT_IN_DEFAULTS, true), name: "x" };
    expect(value.worktree).toBe(true);
    const { onChange } = await openExisting({ value });
    expect(lastOf(onChange).worktree).toBe(false);
    expect(control<HTMLInputElement>("Own git worktree").disabled).toBe(true);
  });

  test("the list shows the sessions of the provider, with the first prompt as text", async () => {
    const { sessions, onAdopt } = await openExisting();
    expect(sessions.listSessions).toHaveBeenCalledWith("room-1", "a");
    const list = screen.getByRole("group", { name: "Sessions in the folder of the room" });
    // The prompt is text: the markup shows as characters.
    expect(within(list).getByText(SESSION.firstPrompt)).toBeTruthy();
    expect(list.querySelector("b")).toBeNull();
    fireEvent.click(within(list).getByRole("radio"));
    expect(lastOf(onAdopt)).toMatchObject({ use: true, session: SESSION });
  });

  test("the confirmation is required", async () => {
    const { onAdopt } = await openExisting({ showErrors: true });
    expect(screen.getByText("Choose a session, or paste a session ID.")).toBeTruthy();
    fireEvent.click(within(screen.getByRole("group", { name: /Sessions/ })).getByRole("radio"));
    expect(screen.getByText("Confirm that you closed the session in the terminal.")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("I closed this session in the terminal"));
    expect(adoptError(lastOf(onAdopt), ROOM_PATH)).toBeNull();
    expect(adoptOf(lastOf(onAdopt))).toEqual({
      sessionId: SESSION.id,
      cwd: SESSION.cwd,
      terminalClosed: true,
    });
    // The adopt note of the provider, from the catalog.
    expect(screen.getByText(TEXTS_A.adoptNote ?? "")).toBeTruthy();
  });

  test("a pasted ID with another folder needs its own confirmation", async () => {
    const { sessions, onAdopt } = await openExisting();
    fireEvent.change(screen.getByLabelText("Paste a session ID"), { target: { value: " s-2 " } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Find session" })));
    expect(sessions.describeSession).toHaveBeenCalledWith("a", "s-2");
    const chosen = screen.getByRole("region", { name: "Chosen session" });
    expect(within(chosen).getByText(/This session works in another folder/)).toBeTruthy();
    fireEvent.click(screen.getByLabelText("I closed this session in the terminal"));
    expect(adoptError(lastOf(onAdopt), ROOM_PATH)).toBe(
      "Confirm the other working directory of the session.",
    );
    fireEvent.click(within(chosen).getByLabelText("Use this folder"));
    expect(adoptError(lastOf(onAdopt), ROOM_PATH)).toBeNull();
    expect(adoptOf(lastOf(onAdopt))?.cwd).toBe("/elsewhere");
  });

  test("a provider with no session list offers only the pasted ID", async () => {
    const value = { ...emptyAgent("b"), name: "x" };
    const { sessions } = await openExisting({ value });
    expect(sessions.listSessions).not.toHaveBeenCalled();
    expect(
      screen.getByText("This provider cannot list its sessions. Paste a session ID."),
    ).toBeTruthy();
    expect(screen.getByLabelText("Paste a session ID")).toBeTruthy();
  });

  test("a failed list and an unknown ID show the error of the core", async () => {
    await openExisting({
      sessions: {
        listSessions: () => Promise.reject(new CoreError("unavailable", "the CLI is busy")),
        describeSession: () => Promise.reject(new CoreError("not_found", "no session s-9")),
      },
    });
    expect(screen.getByText("The sessions could not be read: the CLI is busy")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Find session" }));
    expect(screen.getByText("Enter a session ID.")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Paste a session ID"), { target: { value: "s-9" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Find session" })));
    expect(screen.getByText("The session was not found: no session s-9")).toBeTruthy();
  });

  test("a change of the provider drops the chosen session", async () => {
    const { onAdopt } = await openExisting();
    fireEvent.click(within(screen.getByRole("group", { name: /Sessions/ })).getByRole("radio"));
    fireEvent.change(control("Provider"), { target: { value: "b" } });
    await settle();
    expect(lastOf(onAdopt).session).toBeNull();
  });

  test("New session clears the choice", async () => {
    const { onAdopt } = await openExisting();
    fireEvent.click(screen.getByLabelText("New session"));
    expect(lastOf(onAdopt)).toEqual(NO_ADOPT);
    expect(adoptOf(NO_ADOPT)).toBeNull();
    expect(adoptError(NO_ADOPT, ROOM_PATH)).toBeNull();
  });
});

describe("review round 1 of PR #302", () => {
  test("Edit keeps a stored effort that the model does not list, and shows it", async () => {
    const value = { ...emptyAgent("a"), name: "impl", model: "m-x", effort: "high" as const };
    const { onChange } = renderForm({
      mode: "edit",
      value,
      memberId: "m-1",
      listModels: () =>
        Promise.resolve({
          models: [{ id: "m-x", displayName: "X", isDefault: true, effortLevels: ["low"] }],
          fromFallback: false,
        }),
    });
    await settle();
    expect(onChange).not.toHaveBeenCalled();
    const effort = screen.getByLabelText("Effort") as HTMLSelectElement;
    const stored = screen.getByRole("option", { name: "High (not in the list)" });
    expect((stored as HTMLOptionElement).selected).toBe(true);
    expect(effort.value).toBe("high");
    fireEvent.change(effort, { target: { value: "low" } });
    expect(lastOf(onChange).effort).toBe("low");
  });

  async function openExisting(options: Options = {}) {
    const view = renderForm({ mode: "add", adopt: true, ...options });
    await settle();
    await settle(() => fireEvent.click(screen.getByLabelText("Existing session")));
    return view;
  }

  test("the confirmation is cleared for each new session", async () => {
    const SECOND: SessionOption = { ...SESSION, id: "s-3", firstPrompt: "Second" };
    const { onAdopt } = await openExisting({
      sessions: { listSessions: () => Promise.resolve([SESSION, SECOND]) },
    });
    const list = () => screen.getByRole("group", { name: /Sessions/ });
    const closed = () => screen.getByLabelText("I closed this session in the terminal");
    // Another pick.
    fireEvent.click(within(list()).getAllByRole("radio")[0] as HTMLElement);
    fireEvent.click(closed());
    expect(lastOf(onAdopt).terminalClosed).toBe(true);
    fireEvent.click(within(list()).getAllByRole("radio")[1] as HTMLElement);
    expect(lastOf(onAdopt)).toMatchObject({ session: SECOND, terminalClosed: false });
    // A paste.
    fireEvent.click(closed());
    fireEvent.change(screen.getByLabelText("Paste a session ID"), { target: { value: "s-2" } });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Find session" })));
    expect(lastOf(onAdopt)).toMatchObject({ session: OTHER, terminalClosed: false });
    // A change of the provider.
    fireEvent.click(closed());
    fireEvent.change(control("Provider"), { target: { value: "b" } });
    await settle();
    expect(lastOf(onAdopt)).toMatchObject({ session: null, terminalClosed: false });
  });

  test("a late list of the earlier provider does not show", async () => {
    const late = deferred<SessionOption[]>();
    const TWO = provider("c", {
      displayName: "Gamma CLI",
      capabilities: { ...provider("c").capabilities, listSessions: true },
    });
    const { sessions } = await openExisting({
      providers: [LISTS, TWO],
      sessions: {
        listSessions: (_room, id) =>
          id === "a"
            ? late.promise
            : Promise.resolve([{ ...SESSION, id: "c-1", firstPrompt: "C" }]),
      },
    });
    fireEvent.change(control("Provider"), { target: { value: "c" } });
    await settle();
    expect(sessions.listSessions).toHaveBeenCalledWith("room-1", "c");
    await settle(() => late.resolve([SESSION]));
    const list = screen.getByRole("group", { name: /Sessions/ });
    expect(within(list).getByText("C")).toBeTruthy();
    expect(within(list).queryByText(SESSION.firstPrompt)).toBeNull();
  });

  test("a late Find session of the earlier provider chooses nothing", async () => {
    const late = deferred<SessionOption>();
    const { onAdopt } = await openExisting({
      sessions: { describeSession: () => late.promise },
    });
    fireEvent.change(screen.getByLabelText("Paste a session ID"), { target: { value: "s-2" } });
    fireEvent.click(screen.getByRole("button", { name: "Find session" }));
    fireEvent.change(control("Provider"), { target: { value: "b" } });
    await settle();
    const calls = onAdopt.mock.calls.length;
    await settle(() => late.resolve(OTHER));
    expect(onAdopt.mock.calls.length).toBe(calls);
    expect(screen.queryByRole("region", { name: "Chosen session" })).toBeNull();
  });

  test("Enter sends no second lookup while one runs, and a refusal shows its real text", async () => {
    const late = deferred<SessionOption>();
    const { sessions } = await openExisting({ sessions: { describeSession: () => late.promise } });
    const field = screen.getByLabelText("Paste a session ID");
    fireEvent.change(field, { target: { value: "s-2" } });
    fireEvent.keyDown(field, { key: "Enter" });
    fireEvent.keyDown(field, { key: "Enter" });
    expect(sessions.describeSession).toHaveBeenCalledTimes(1);
    await settle(() => late.reject(new CoreError("unavailable", "the CLI did not answer")));
    expect(screen.getByText("The session could not be read: the CLI did not answer")).toBeTruthy();
  });
});
