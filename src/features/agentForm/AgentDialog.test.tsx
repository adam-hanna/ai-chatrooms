// The agent dialog (docs/design-m5.md, sections 15.2 and 15.7): each use of
// the table of 15.2 (the title, the fields, the buttons, the first focus),
// Tab stays inside, Escape, the discard question, busy, the error of the
// core, the page is inert, and the focus returns.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { type JSX, useRef, useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewModerator } from "../../bindings/NewModerator";
import { CoreError } from "../../core/errors";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import { deferred, provider } from "../../state/testing";
import { chooseOption, failOnConsoleErrors, settle } from "../../state/testingDom";
import { AgentDialog, DISCARD_QUESTION, REMOVED_NAME_NOTE, REPLACE_WARNING } from "./AgentDialog";
import { MODERATOR_PERMISSIONS_LINE, MODERATOR_PROVIDER_NOTE } from "./AgentForm";
import { ROLE_PRESETS } from "./rolePresets";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const PROVIDERS = [provider("provider-a"), provider("provider-b")];
const listModels = () => Promise.resolve({ models: [], fromFallback: false });

const AGENT: NewAgent = {
  name: "impl",
  role: "implementer",
  about: "",
  provider: "provider-a",
  model: null,
  effort: null,
  prompt: "Fix bugs.",
  isModerator: false,
  worktree: false,
  permissionPreset: "edit_worktree",
  contextPolicy: null,
  compactThreshold: 75,
};

const MODERATOR: NewModerator = {
  name: "moderator",
  settings: {
    provider: "provider-a",
    model: null,
    effort: null,
    about: "",
    prompt: "Decide.",
    contextPolicy: null,
    compactThreshold: null,
  },
};

type Calls = { onSubmit: () => Promise<void>; onClose: () => void };

/** The page with the button that opens the dialog, and the dialog. */
function AgentHarness(
  props: Calls & { mode: "new" | "add" | "edit"; title?: string },
): JSX.Element {
  const [open, setOpen] = useState(false);
  const [value, setValue] = useState(AGENT);
  const opener = useRef<HTMLButtonElement>(null);
  return (
    <div>
      <button type="button" ref={opener} onClick={() => setOpen(true)}>
        Open
      </button>
      {open && (
        <AgentDialog
          kind="agent"
          mode={props.mode}
          title={props.title ?? "Add agent"}
          roomPromptBytes={1024}
          onSubmit={props.onSubmit}
          onClose={() => {
            props.onClose();
            setOpen(false);
          }}
          returnFocus={[opener]}
          form={{
            value,
            providers: PROVIDERS,
            repo: null,
            roomHasModerator: true,
            listModels,
            onChange: setValue,
            mode: props.mode,
            defaults: AGENT_DEFAULTS,
            rules:
              props.mode === "edit"
                ? { listRules: () => Promise.resolve([]), revokeRule: () => Promise.resolve() }
                : undefined,
            memberId: props.mode === "edit" ? "impl" : undefined,
          }}
        />
      )}
    </div>
  );
}

function ModeratorHarness(
  props: Calls & {
    mode: "new" | "edit" | "replace" | "add";
    title: string;
    onValue?: (value: NewModerator) => void;
  },
): JSX.Element {
  const [open, setOpen] = useState(false);
  const [value, setValue] = useState(MODERATOR);
  const opener = useRef<HTMLButtonElement>(null);
  return (
    <div>
      <button type="button" ref={opener} onClick={() => setOpen(true)}>
        Open
      </button>
      {open && (
        <AgentDialog
          kind="moderator"
          mode={props.mode}
          title={props.title}
          value={value}
          providers={PROVIDERS}
          defaults={AGENT_DEFAULTS}
          listModels={listModels}
          roomPromptBytes={0}
          onChange={(next) => {
            props.onValue?.(next);
            setValue(next);
          }}
          onSubmit={props.onSubmit}
          onClose={() => {
            props.onClose();
            setOpen(false);
          }}
          returnFocus={[opener]}
          takenNames={["moderator", "impl"]}
        />
      )}
    </div>
  );
}

function calls() {
  return { onSubmit: vi.fn(() => Promise.resolve()), onClose: vi.fn(() => undefined) };
}

async function open(ui: JSX.Element, name: string): Promise<HTMLElement> {
  render(ui);
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open" })));
  return screen.getByRole("dialog", { name });
}

function labelsOf(dialog: HTMLElement): string[] {
  return [...dialog.querySelectorAll("label")].map((label) => label.textContent ?? "");
}

describe("the uses of the table of design-m5 15.2", () => {
  test("Wizard, a new agent: the title, the buttons, the focus on Name", async () => {
    const dialog = await open(<AgentHarness {...calls()} mode="new" />, "Add agent");
    const box = within(dialog);
    expect(document.activeElement).toBe(box.getByLabelText("Name"));
    expect(box.getByRole("button", { name: "Add agent" })).toBeTruthy();
    expect(box.getByRole("button", { name: "Cancel" })).toBeTruthy();
    expect(box.queryByLabelText("Moderator")).toBeNull();
  });

  test("Wizard, an agent of the list: the button Done", async () => {
    const dialog = await open(
      <AgentHarness {...calls()} mode="new" title="Edit impl" />,
      "Edit impl",
    );
    // The wizard gives the label; the mode stays `new`.
    expect(within(dialog).queryByRole("button", { name: "Add agent" })).not.toBeNull();
  });

  test("Members panel, Edit: Save, the notes, the rules list, the focus on Role", async () => {
    const dialog = await open(
      <AgentHarness {...calls()} mode="edit" title="Edit impl" />,
      "Edit impl",
    );
    const box = within(dialog);
    expect(document.activeElement).toBe(box.getByLabelText("Role"));
    expect(box.getByRole("button", { name: "Save" })).toBeTruthy();
    expect(box.getAllByText("Applies at the next turn.").length).toBeGreaterThan(0);
    expect(box.getAllByText("Applies at once.").length).toBeGreaterThan(0);
    expect(box.getByRole("region", { name: "Always allow rules" })).toBeTruthy();
  });

  test("the role field offers no preset moderator", async () => {
    const dialog = await open(<AgentHarness {...calls()} mode="new" />, "Add agent");
    const list = dialog.querySelector("datalist");
    const roles = [...(list?.querySelectorAll("option") ?? [])].map((option) => option.value);
    expect(roles).not.toContain("moderator");
    expect(roles).toEqual(
      ROLE_PRESETS.filter((preset) => preset.role !== "moderator").map((preset) => preset.role),
    );
    // A typed role "moderator" is free text: it fills no prompt.
    fireEvent.change(within(dialog).getByLabelText("Role"), { target: { value: "moderator" } });
    expect((within(dialog).getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe(
      "Fix bugs.",
    );
  });

  test("under the prompt: the shared note and the size line of the room", async () => {
    const dialog = await open(<AgentHarness {...calls()} mode="new" />, "Add agent");
    const box = within(dialog);
    expect(
      box.getByText(
        "The moderator sees this prompt. Each agent can read it with the members tool.",
      ),
    ).toBeTruthy();
    // 1024 bytes of the other agents and the 9 bytes of "Fix bugs.".
    expect(box.getByText("Prompts of the room: 1.1 of 64 KB.")).toBeTruthy();
    fireEvent.change(box.getByLabelText("Prompt"), { target: { value: "x".repeat(65 * 1024) } });
    const line = box.getByText("Prompts of the room: 66 of 64 KB.");
    expect(line.classList.contains("field-error")).toBe(true);
    // The prompt names the size line, so a screen reader reads it with the field.
    const described = box.getByLabelText("Prompt").getAttribute("aria-describedby") ?? "";
    expect(described.split(" ")).toContain(line.id);
  });

  test("Wizard, the moderator: the fields, the permissions line, the focus on Provider", async () => {
    const dialog = await open(
      <ModeratorHarness {...calls()} mode="new" title="Edit moderator" />,
      "Edit moderator",
    );
    const box = within(dialog);
    expect(document.activeElement).toBe(box.getByLabelText("Provider"));
    expect(labelsOf(dialog)).toEqual([
      "Name",
      "Provider",
      "Model",
      "Effort",
      "About this agent",
      "Prompt",
      "When the context is full",
      "Threshold (percent)",
    ]);
    expect(box.getByText(MODERATOR_PERMISSIONS_LINE)).toBeTruthy();
    expect(box.queryByLabelText("Role")).toBeNull();
    expect(box.queryByLabelText("Permission preset")).toBeNull();
    expect(box.queryByText("Own git worktree")).toBeNull();
    expect(box.getByRole("button", { name: "Done" })).toBeTruthy();
  });

  test("Members panel, the moderator: Provider read-only, no rules list, the focus on Model", async () => {
    const dialog = await open(
      <ModeratorHarness {...calls()} mode="edit" title="Edit moderator" />,
      "Edit moderator",
    );
    const box = within(dialog);
    expect(document.activeElement).toBe(box.getByLabelText("Model"));
    expect((box.getByLabelText("Provider") as HTMLSelectElement).disabled).toBe(true);
    const note = box.getByText(MODERATOR_PROVIDER_NOTE);
    expect(box.getByLabelText("Provider").getAttribute("aria-describedby")).toContain(note.id);
    expect(box.queryByRole("region", { name: "Always allow rules" })).toBeNull();
    expect((box.getByLabelText("Name") as HTMLInputElement).readOnly).toBe(true);
    // Model, effort and prompt. The description applies at the next turn of
    // the other agents (review of PR #430).
    expect(box.getAllByText("Applies at the next turn.").length).toBe(3);
    expect(box.getByText("The other agents get it at their next turn.")).toBeTruthy();
    expect(box.getByRole("button", { name: "Save" })).toBeTruthy();
  });

  test("Replace moderator: the name read-only, the warning, the focus on Cancel", async () => {
    const dialog = await open(
      <ModeratorHarness {...calls()} mode="replace" title="Replace moderator" />,
      "Replace moderator",
    );
    const box = within(dialog);
    expect(document.activeElement).toBe(box.getByRole("button", { name: "Cancel" }));
    expect((box.getByLabelText("Name") as HTMLInputElement).readOnly).toBe(true);
    expect(box.getByText(REPLACE_WARNING)).toBeTruthy();
    expect(box.getByRole("button", { name: "Replace moderator" })).toBeTruthy();
    // The provider can change at a replace.
    expect((box.getByLabelText("Provider") as HTMLSelectElement).disabled).toBe(false);
  });

  test("Add moderator: the name hint, the focus on Provider, a taken name is an error", async () => {
    const onSubmit = vi.fn(() => Promise.resolve());
    const dialog = await open(
      <ModeratorHarness onSubmit={onSubmit} onClose={vi.fn()} mode="add" title="Add moderator" />,
      "Add moderator",
    );
    const box = within(dialog);
    expect(document.activeElement).toBe(box.getByLabelText("Provider"));
    expect(box.getByText(REMOVED_NAME_NOTE)).toBeTruthy();
    // The harness starts with "moderator", a taken name.
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Add moderator" })));
    expect(onSubmit).not.toHaveBeenCalled();
    expect(box.getByText('Another agent has the name "moderator".')).toBeTruthy();
    fireEvent.change(box.getByLabelText("Name"), { target: { value: "moderator-2" } });
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Add moderator" })));
    expect(onSubmit).toHaveBeenCalledTimes(1);
  });
});

describe("the modal rules", () => {
  test("the page is inert while the dialog is open, and the focus returns to the opener", async () => {
    const dialog = await open(<AgentHarness {...calls()} mode="new" />, "Add agent");
    const page = screen.getByRole("button", { name: "Open", hidden: true }).closest("body > div");
    expect(page?.hasAttribute("inert")).toBe(true);
    await settle(() => fireEvent.keyDown(dialog, { key: "Escape" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(page?.hasAttribute("inert")).toBe(false);
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Open" }));
  });

  test("Tab and Shift+Tab stay in the dialog", async () => {
    const dialog = await open(<AgentHarness {...calls()} mode="new" />, "Add agent");
    const cancel = within(dialog).getByRole("button", { name: "Cancel" });
    // A blur of Name marks it as touched: a state change of the form.
    await settle(() => cancel.focus());
    fireEvent.keyDown(dialog, { key: "Tab" });
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).not.toBe(cancel);
    fireEvent.keyDown(dialog, { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(cancel);
    await settle();
  });

  test("with no change, Cancel closes at once", async () => {
    const props = calls();
    const dialog = await open(<AgentHarness {...props} mode="new" />, "Add agent");
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })));
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });

  test("with a changed field, Escape and Cancel ask; Keep editing has the focus", async () => {
    const props = calls();
    const dialog = await open(<AgentHarness {...props} mode="new" />, "Add agent");
    const box = within(dialog);
    fireEvent.change(box.getByLabelText("Name"), { target: { value: "tester" } });
    await settle(() => fireEvent.keyDown(dialog, { key: "Escape" }));
    expect(props.onClose).not.toHaveBeenCalled();
    expect(box.getByText(DISCARD_QUESTION)).toBeTruthy();
    expect(document.activeElement).toBe(box.getByRole("button", { name: "Keep editing" }));
    // Keep editing: the form stays with the change, the focus on Cancel.
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Keep editing" })));
    expect(box.queryByText(DISCARD_QUESTION)).toBeNull();
    expect((box.getByLabelText("Name") as HTMLInputElement).value).toBe("tester");
    const cancel = box.getByRole("button", { name: "Cancel" });
    expect(document.activeElement).toBe(cancel);
    // Escape in the question is Keep editing.
    await settle(() => fireEvent.click(cancel));
    await settle(() => fireEvent.keyDown(dialog, { key: "Escape" }));
    expect(box.queryByText(DISCARD_QUESTION)).toBeNull();
    expect(props.onClose).not.toHaveBeenCalled();
    // Discard closes.
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Cancel" })));
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Discard" })));
    expect(props.onClose).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("busy: the fields are disabled, Escape and Cancel do nothing", async () => {
    const call = deferred<void>();
    const props = { onSubmit: vi.fn(() => call.promise), onClose: vi.fn() };
    const dialog = await open(<AgentHarness {...props} mode="new" />, "Add agent");
    const box = within(dialog);
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Add agent" })));
    const busyButton = box.getByRole("button", { name: "Adding…" });
    expect(busyButton.getAttribute("aria-disabled")).toBe("true");
    expect(box.getByLabelText("Name").matches(":disabled")).toBe(true);
    await settle(() => fireEvent.keyDown(dialog, { key: "Escape" }));
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Cancel" })));
    // A second submit while the call runs sends nothing.
    await settle(() => fireEvent.click(busyButton));
    expect(props.onClose).not.toHaveBeenCalled();
    expect(props.onSubmit).toHaveBeenCalledTimes(1);
    await settle(() => call.resolve());
    expect(box.getByLabelText("Name").matches(":disabled")).toBe(false);
  });

  // Issue #439: a browser sends `input` before `change` for a select. A
  // render between the two events set the select back to the old value, so
  // the first choice in a dialog was lost.
  const firstSelectChanges: { use: string; ui: () => JSX.Element; title: string; field: string }[] =
    [
      {
        use: "Add agent",
        ui: () => <AgentHarness {...calls()} mode="new" />,
        title: "Add agent",
        field: "Provider",
      },
      {
        use: "Edit agent",
        ui: () => <AgentHarness {...calls()} mode="edit" title="Edit impl" />,
        title: "Edit impl",
        field: "Permission preset",
      },
      {
        use: "Replace moderator",
        ui: () => <ModeratorHarness {...calls()} mode="replace" title="Replace moderator" />,
        title: "Replace moderator",
        field: "Provider",
      },
      {
        use: "Add moderator",
        ui: () => <ModeratorHarness {...calls()} mode="add" title="Add moderator" />,
        title: "Add moderator",
        field: "Provider",
      },
      {
        use: "Edit moderator",
        ui: () => <ModeratorHarness {...calls()} mode="edit" title="Edit moderator" />,
        title: "Edit moderator",
        field: "When the context is full",
      },
    ];
  test.each(firstSelectChanges)(
    "$use: the first choice in a select stays, with the event order of a browser",
    async ({ ui, title, field }) => {
      const dialog = await open(ui(), title);
      const select = within(dialog).getByLabelText(field) as HTMLSelectElement;
      const before = select.value;
      const other = [...select.options].find(
        (option) => !option.disabled && option.value !== "" && option.value !== before,
      );
      if (other === undefined) throw new Error(`${field} has no other option`);
      await chooseOption(select, other.value);
      expect(select.value).toBe(other.value);
      // The change counts: Escape asks first.
      await settle(() => fireEvent.keyDown(dialog, { key: "Escape" }));
      expect(within(dialog).getByText(DISCARD_QUESTION)).toBeTruthy();
    },
  );

  test("an error of the core shows in the dialog, and the dialog stays open", async () => {
    const props = {
      onSubmit: vi.fn(() =>
        Promise.reject(new CoreError("internal", "the hub step set_moderator is not implemented")),
      ),
      onClose: vi.fn(),
    };
    const dialog = await open(
      <ModeratorHarness {...props} mode="replace" title="Replace moderator" />,
      "Replace moderator",
    );
    await settle(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: "Replace moderator" })),
    );
    expect(within(dialog).getByRole("alert").textContent).toBe(
      "the hub step set_moderator is not implemented",
    );
    expect(screen.getByRole("dialog", { name: "Replace moderator" })).toBe(dialog);
    expect(props.onClose).not.toHaveBeenCalled();
  });
});
