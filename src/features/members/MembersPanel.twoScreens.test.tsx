// Phone issue 1.3 (docs/design-phone.md, section 11.2): the Edit dialog and
// Add agent while another screen or window changes the same agent or the
// defaults.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { NewMember } from "../../bindings/NewMember";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { CoreError } from "../../core/errors";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import { HUMAN, member, provider, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { CHANGED_ELSEWHERE, USE_NEW_VALUES } from "../settings/ChangedLine";
import { MembersPanel } from "./MembersPanel";
import { type PanelProps, ROOM_PROPS } from "./testing";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const IMPL = member("impl", { joinedSeq: 2, promptBytes: 4 });
const MODERATOR = member("mod", {
  name: "moderator",
  role: "moderator",
  isModerator: true,
  permissionPreset: "ask",
  promptBytes: 4,
});

const SETTINGS: AgentSettings = {
  role: "implementer",
  about: "",
  prompt: "AAAA",
  model: null,
  effort: null,
  permissionPreset: "ask",
  contextPolicy: "compact",
  compactThreshold: 75,
};

type Edit = (
  memberId: string,
  settings: AgentSettings,
  expected: PermissionPreset,
) => Promise<void>;

/** A members panel whose `readSettings` gives the value of `stored` at each call. */
function renderPanel(change: Partial<PanelProps> = {}) {
  const stored = { value: SETTINGS };
  const readSettings = vi.fn(() => Promise.resolve(stored.value));
  const onEdit = vi.fn<Edit>(() => Promise.resolve());
  const props: PanelProps = {
    members: [HUMAN, IMPL, MODERATOR],
    providers: [provider("provider-a")],
    activity: {},
    onRetry: vi.fn(() => Promise.resolve()),
    ...ROOM_PROPS,
    room: summary({ hasModerator: true }),
    onEdit,
    readSettings,
    defaults: AGENT_DEFAULTS,
    rules: { listRules: () => Promise.resolve([]), revokeRule: () => Promise.resolve() },
    ...change,
  };
  const view = render(<MembersPanel {...props} />);
  return {
    stored,
    readSettings,
    onEdit,
    /** The core sends a new view of each member (`member://changed`): same fields, a new object. */
    async memberChanged() {
      props.members = props.members.map((item) => ({ ...item }));
      await settle(() => view.rerender(<MembersPanel {...props} />));
    },
    async defaults(next: AgentDefaults) {
      props.defaults = next;
      await settle(() => view.rerender(<MembersPanel {...props} />));
    },
  };
}

async function openEdit(name: string): Promise<HTMLElement> {
  await settle(() => fireEvent.click(screen.getByRole("button", { name: `Edit ${name}` })));
  return screen.getByRole("dialog", { name: `Edit ${name}` });
}

function prompt(dialog: HTMLElement): HTMLTextAreaElement {
  return within(dialog).getByLabelText("Prompt") as HTMLTextAreaElement;
}

describe("the Edit dialog when another screen changes the agent", () => {
  test("a form with no change takes the new values, and shows no line", async () => {
    const panel = renderPanel();
    const dialog = await openEdit("impl");
    expect(prompt(dialog).value).toBe("AAAA");
    // A prompt of the same length: the sizes are the same, the values are not.
    panel.stored.value = { ...SETTINGS, prompt: "BBBB", permissionPreset: "full_auto" };
    await panel.memberChanged();
    const now = screen.getByRole("dialog", { name: "Edit impl" });
    expect(prompt(now).value).toBe("BBBB");
    expect(within(now).queryByText(CHANGED_ELSEWHERE)).toBeNull();
    await settle(() => fireEvent.click(within(now).getByRole("button", { name: "Save" })));
    // The form now sends the preset of the new read.
    expect(panel.onEdit.mock.calls.at(-1)?.[2]).toBe("full_auto");
  });

  test("Save sends the preset that the form read, not the preset of the form, as the expected preset", async () => {
    const panel = renderPanel();
    const dialog = await openEdit("impl");
    fireEvent.change(within(dialog).getByLabelText("Permission preset"), {
      target: { value: "edit_worktree" },
    });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save" })));
    expect(panel.onEdit.mock.calls.at(-1)?.[1]).toMatchObject({
      permissionPreset: "edit_worktree",
    });
    expect(panel.onEdit.mock.calls.at(-1)?.[2]).toBe("ask");
  });

  test("a new view with the same values changes nothing", async () => {
    const panel = renderPanel();
    const dialog = await openEdit("impl");
    fireEvent.change(prompt(dialog), { target: { value: "Mine." } });
    await panel.memberChanged();
    expect(within(dialog).queryByText(CHANGED_ELSEWHERE)).toBeNull();
    expect(prompt(dialog).value).toBe("Mine.");
  });

  test("a form with a change keeps its text and shows the line; Use the new values takes them", async () => {
    const panel = renderPanel();
    const dialog = await openEdit("impl");
    fireEvent.change(prompt(dialog), { target: { value: "Mine." } });
    panel.stored.value = { ...SETTINGS, prompt: "BBBB", permissionPreset: "full_auto" };
    await panel.memberChanged();
    expect(prompt(dialog).value).toBe("Mine.");
    expect(within(dialog).getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    // A save of the stale form sends the preset of the first read.
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save" })));
    expect(panel.onEdit.mock.calls.at(-1)?.[2]).toBe("ask");
  });

  test("Use the new values puts the new read into the form", async () => {
    const panel = renderPanel();
    const dialog = await openEdit("impl");
    fireEvent.change(prompt(dialog), { target: { value: "Mine." } });
    panel.stored.value = { ...SETTINGS, prompt: "BBBB", permissionPreset: "full_auto" };
    await panel.memberChanged();
    await settle(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: USE_NEW_VALUES })),
    );
    const now = screen.getByRole("dialog", { name: "Edit impl" });
    expect(prompt(now).value).toBe("BBBB");
    expect(within(now).queryByText(CHANGED_ELSEWHERE)).toBeNull();
  });

  test("a conflict compares again; after Use the new values the save sends the new preset", async () => {
    const panel = renderPanel();
    let refuse = true;
    panel.onEdit.mockImplementation(() =>
      refuse
        ? Promise.reject(
            new CoreError(
              "conflict",
              "This changed in the meantime. Look at the new values and try again.",
            ),
          )
        : Promise.resolve(),
    );
    const dialog = await openEdit("impl");
    fireEvent.change(prompt(dialog), { target: { value: "Mine." } });
    // Another screen changed the preset; no event came (a lost event).
    panel.stored.value = { ...SETTINGS, permissionPreset: "edit_worktree" };
    const reads = panel.readSettings.mock.calls.length;
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save" })));
    expect(panel.onEdit.mock.calls.at(-1)?.[2]).toBe("ask");
    expect(within(dialog).getByRole("alert").textContent).toContain(
      "This changed in the meantime.",
    );
    expect(panel.readSettings.mock.calls.length).toBe(reads + 1);
    expect(within(dialog).getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    expect(prompt(dialog).value).toBe("Mine.");
    await settle(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: USE_NEW_VALUES })),
    );
    const now = screen.getByRole("dialog", { name: "Edit impl" });
    fireEvent.change(prompt(now), { target: { value: "Mine." } });
    refuse = false;
    await settle(() => fireEvent.click(within(now).getByRole("button", { name: "Save" })));
    expect(panel.onEdit.mock.calls.at(-1)?.[1]).toMatchObject({
      prompt: "Mine.",
      permissionPreset: "edit_worktree",
    });
    expect(panel.onEdit.mock.calls.at(-1)?.[2]).toBe("edit_worktree");
  });

  test("Edit moderator: a form with a change shows the line and keeps its text", async () => {
    const panel = renderPanel();
    panel.stored.value = { ...SETTINGS, role: "moderator" };
    const dialog = await openEdit("moderator");
    fireEvent.change(prompt(dialog), { target: { value: "Mine." } });
    panel.stored.value = { ...SETTINGS, role: "moderator", prompt: "BBBB" };
    await panel.memberChanged();
    expect(prompt(dialog).value).toBe("Mine.");
    expect(within(dialog).getByText(CHANGED_ELSEWHERE)).toBeTruthy();
  });
});

describe("Add agent when the default preset changes (phone issue 1.3)", () => {
  async function openAdd() {
    const onAddAgent = vi.fn((_member: NewMember) => Promise.resolve());
    const panel = renderPanel({ onAddAgent });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const dialog = screen.getByRole("dialog", { name: "Add agent" });
    return { panel, dialog, onAddAgent };
  }

  const presetOf = (dialog: HTMLElement) =>
    (within(dialog).getByLabelText("Permission preset") as HTMLSelectElement).value;

  test("a form with no change takes the new preset and shows the line", async () => {
    const { panel, dialog } = await openAdd();
    expect(within(dialog).queryByText(CHANGED_ELSEWHERE)).toBeNull();
    await panel.defaults({ ...AGENT_DEFAULTS, permissionPreset: "full_auto" });
    expect(presetOf(dialog)).toBe("full_auto");
    expect(within(dialog).getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: USE_NEW_VALUES }));
    expect(within(dialog).queryByText(CHANGED_ELSEWHERE)).toBeNull();
  });

  test("a form with a chosen preset keeps it, shows the line, and Use the new values takes the default", async () => {
    const { panel, dialog } = await openAdd();
    fireEvent.change(within(dialog).getByLabelText("Permission preset"), {
      target: { value: "ask" },
    });
    await panel.defaults({ ...AGENT_DEFAULTS, permissionPreset: "full_auto" });
    expect(presetOf(dialog)).toBe("ask");
    expect(within(dialog).getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: USE_NEW_VALUES }));
    expect(presetOf(dialog)).toBe("full_auto");
  });

  test("a new value of another default field shows no line", async () => {
    const { panel, dialog } = await openAdd();
    await panel.defaults({ ...AGENT_DEFAULTS, compactThreshold: 60 });
    expect(within(dialog).queryByText(CHANGED_ELSEWHERE)).toBeNull();
  });
});
