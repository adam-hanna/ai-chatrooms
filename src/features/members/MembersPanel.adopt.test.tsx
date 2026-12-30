// The agent form of issue #283 in the members panel: the Existing session
// tab of Add agent sends `NewMember.adopt` (PRD F3; docs/design-m3.md, 9.2),
// and the Edit dialog shows the fields that Save ignores read-only, with
// the "Always allow" rules (sections 7.2, 10.1).

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { NewMember } from "../../bindings/NewMember";
import type { SessionOption } from "../../bindings/SessionOption";
import { CoreError } from "../../core/errors";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import { HUMAN, member, provider, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { MembersPanel } from "./MembersPanel";
import { type PanelProps, ROOM_PROPS } from "./testing";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const ROOM = summary({ repoPath: "/work/repo" });
const LISTS = provider("provider-a", {
  capabilities: { ...provider("provider-a").capabilities, listSessions: true },
});
const SESSION: SessionOption = {
  id: "s-1",
  firstPrompt: "Fix the parser",
  cwd: "/work/repo",
  lastActive: 1,
};
const SETTINGS: AgentSettings = {
  role: "implementer",
  about: "",
  prompt: "Write code.",
  model: null,
  effort: null,
  permissionPreset: "edit_worktree",
  contextPolicy: "compact",
  compactThreshold: 75,
};

function renderPanel(change: Partial<PanelProps> = {}) {
  const props: PanelProps = {
    members: [HUMAN, member("impl", { worktreePath: "/work/wt/impl", branch: "impl" })],
    providers: [LISTS],
    activity: {},
    onRetry: () => Promise.resolve(),
    ...ROOM_PROPS,
    room: ROOM,
    onEdit: vi.fn(() => Promise.resolve()),
    readSettings: () => Promise.resolve(SETTINGS),
    defaults: AGENT_DEFAULTS,
    sessions: {
      listSessions: () => Promise.resolve([SESSION]),
      describeSession: () => Promise.reject(new CoreError("not_found", "no session")),
    },
    rules: {
      listRules: () =>
        Promise.resolve([
          {
            id: "r-1",
            memberId: "impl",
            tool: "Bash",
            input: '{"command":"ls"}',
            createdAt: 1,
            kind: "exact",
            starts: [],
            unsandboxed: false,
          },
        ]),
      revokeRule: () => Promise.resolve(),
    },
    ...change,
  };
  return render(<MembersPanel {...props} />);
}

describe("Add agent, Existing session", () => {
  test("the tab sends the adopted session to add_member", async () => {
    const onAddAgent = vi.fn<(member: NewMember) => Promise<void>>(() => Promise.resolve());
    renderPanel({ onAddAgent });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const form = within(screen.getByRole("dialog", { name: "Add agent" }));
    await settle(() => fireEvent.click(form.getByLabelText("Existing session")));
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "old" } });
    fireEvent.click(within(form.getByRole("group", { name: /Sessions/ })).getByRole("radio"));
    // No add before the confirmation.
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(onAddAgent).not.toHaveBeenCalled();
    expect(form.getByText("Confirm that you closed the session in the terminal.")).toBeTruthy();
    fireEvent.click(form.getByLabelText("I closed this session in the terminal"));
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(onAddAgent).toHaveBeenCalledTimes(1);
    const sent = onAddAgent.mock.calls[0]?.[0];
    expect(sent?.adopt).toEqual({ sessionId: "s-1", cwd: "/work/repo", terminalClosed: true });
    expect(sent?.agent.worktree).toBe(false);
  });

  test("a new session sends no adopt", async () => {
    const onAddAgent = vi.fn<(member: NewMember) => Promise<void>>(() => Promise.resolve());
    renderPanel({ onAddAgent });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const form = within(screen.getByRole("dialog", { name: "Add agent" }));
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "fresh" } });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(onAddAgent.mock.calls[0]?.[0].adopt).toBeNull();
  });
});

describe("Add agent, the worktree default (docs/design-m3.md, section 12)", () => {
  const GIT = {
    path: "/work/repo",
    isGit: true,
    missing: false,
    toplevel: "/work/repo",
    branch: "main",
    branches: ["main"],
    dirty: false,
    error: null,
  };

  async function addOne(change: Partial<PanelProps>) {
    const onAddAgent = vi.fn<(member: NewMember) => Promise<void>>(() => Promise.resolve());
    renderPanel({ onAddAgent, ...change });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const form = within(screen.getByRole("dialog", { name: "Add agent" }));
    const box = form.getByLabelText("Own git worktree") as HTMLInputElement;
    const checked = box.checked;
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "wt" } });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    return { checked, sent: onAddAgent.mock.calls[0]?.[0] };
  }

  test("a git room with the default on: the box is checked and add_member gets it", async () => {
    const { checked, sent } = await addOne({ repo: GIT });
    expect(checked).toBe(true);
    expect(sent?.agent.worktree).toBe(true);
  });

  test("a room with no git repository: the worktree is off", async () => {
    const { checked, sent } = await addOne({ repo: { ...GIT, isGit: false, toplevel: null } });
    expect(checked).toBe(false);
    expect(sent?.agent.worktree).toBe(false);
  });

  test("the default off: the worktree is off", async () => {
    const { checked } = await addOne({
      repo: GIT,
      defaults: { ...AGENT_DEFAULTS, worktree: false },
    });
    expect(checked).toBe(false);
  });
});

describe("Add agent, a refused adoption", () => {
  test("SessionInUse shows the text of the core", async () => {
    const onAddAgent = vi.fn(() =>
      Promise.reject(
        new CoreError("invalid", "the app already uses this session; choose another session"),
      ),
    );
    renderPanel({ onAddAgent });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const form = within(screen.getByRole("dialog", { name: "Add agent" }));
    await settle(() => fireEvent.click(form.getByLabelText("Existing session")));
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "old" } });
    fireEvent.click(within(form.getByRole("group", { name: /Sessions/ })).getByRole("radio"));
    fireEvent.click(form.getByLabelText("I closed this session in the terminal"));
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(
      screen.getByText("the app already uses this session; choose another session"),
    ).toBeTruthy();
    // The form stays, with the choice.
    expect(screen.getByRole("dialog", { name: "Add agent" })).toBeTruthy();
  });
});

describe("the Edit dialog", () => {
  test("name, provider and worktree are read-only; the rules show", async () => {
    renderPanel();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const form = within(screen.getByRole("dialog", { name: "Edit impl" }));
    expect((form.getByLabelText("Name") as HTMLInputElement).readOnly).toBe(true);
    expect((form.getByLabelText("Provider") as HTMLSelectElement).disabled).toBe(true);
    expect((form.getByLabelText("Own git worktree") as HTMLInputElement).disabled).toBe(true);
    // M5 (docs/design-m5.md, section 15): the form has no Moderator check box.
    expect(form.queryByLabelText("Moderator")).toBeNull();
    expect((form.getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("Write code.");
    expect(form.getByRole("region", { name: "Always allow rules" })).toBeTruthy();
    expect(form.getByText('{"command":"ls"}')).toBeTruthy();
  });

  test("an Edit of another field keeps the prompt", async () => {
    const onEdit = vi.fn(() => Promise.resolve());
    renderPanel({ onEdit });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const form = within(screen.getByRole("dialog", { name: "Edit impl" }));
    fireEvent.change(form.getByLabelText("Permission preset"), { target: { value: "ask" } });
    fireEvent.change(form.getByLabelText("When the context is full"), {
      target: { value: "manual" },
    });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Save" })));
    // Phone issue 1.3: the third value is the preset that the dialog read.
    expect(onEdit).toHaveBeenCalledWith(
      "impl",
      {
        ...SETTINGS,
        permissionPreset: "ask",
        contextPolicy: "manual",
      },
      SETTINGS.permissionPreset,
    );
  });

  test("Escape in the Remove question closes only the question", async () => {
    renderPanel();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const dialog = within(screen.getByRole("dialog", { name: "Edit impl" }));
    const remove = dialog.getByRole("button", {
      name: "Remove the rule for Bash: Exact input only",
    });
    fireEvent.click(remove);
    await settle();
    // The focus is on Cancel of the question.
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Escape" });
    await settle();
    expect(screen.getByRole("dialog", { name: "Edit impl" })).toBeTruthy();
    expect(dialog.queryByRole("group", { name: "Remove the rule" })).toBeNull();
    expect(document.activeElement).toBe(remove);
  });
});
