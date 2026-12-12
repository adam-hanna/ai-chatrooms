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
          { id: "r-1", memberId: "impl", tool: "Bash", input: '{"command":"ls"}', createdAt: 1 },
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
    const form = within(screen.getByRole("region", { name: "Add agent" }));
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
    const form = within(screen.getByRole("region", { name: "Add agent" }));
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "fresh" } });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    expect(onAddAgent.mock.calls[0]?.[0].adopt).toBeNull();
  });
});

describe("the Edit dialog", () => {
  test("name, provider, worktree and moderator are read-only; the rules show", async () => {
    renderPanel();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const form = within(screen.getByRole("region", { name: "Edit impl" }));
    expect((form.getByLabelText("Name") as HTMLInputElement).readOnly).toBe(true);
    expect((form.getByLabelText("Provider") as HTMLSelectElement).disabled).toBe(true);
    expect((form.getByLabelText("Own git worktree") as HTMLInputElement).disabled).toBe(true);
    expect((form.getByLabelText("Moderator") as HTMLInputElement).disabled).toBe(true);
    expect((form.getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("Write code.");
    expect(form.getByRole("region", { name: "Always allow rules" })).toBeTruthy();
    expect(form.getByText('{"command":"ls"}')).toBeTruthy();
  });

  test("an Edit of another field keeps the prompt", async () => {
    const onEdit = vi.fn(() => Promise.resolve());
    renderPanel({ onEdit });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const form = within(screen.getByRole("region", { name: "Edit impl" }));
    fireEvent.change(form.getByLabelText("Permission preset"), { target: { value: "ask" } });
    fireEvent.change(form.getByLabelText("When the context is full"), {
      target: { value: "manual" },
    });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Save" })));
    expect(onEdit).toHaveBeenCalledWith("impl", {
      ...SETTINGS,
      permissionPreset: "ask",
      contextPolicy: "manual",
    });
  });
});
