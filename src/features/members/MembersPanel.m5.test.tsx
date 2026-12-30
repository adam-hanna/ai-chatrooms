// M5 parts of the members panel (docs/design-m5.md, sections 13.4 to 13.7
// and 15.2): the member cards with the basic data, the moderator card,
// Add agent, Edit, Replace and Add moderator in the agent dialog.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { type JSX, useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { MemberView } from "../../bindings/MemberView";
import type { NewModerator } from "../../bindings/NewModerator";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import { CoreError } from "../../core/errors";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import { HUMAN, member, provider, summary } from "../../state/testing";
import { chooseOption, failOnConsoleErrors, settle } from "../../state/testingDom";
import { DISCARD_QUESTION, REMOVED_NAME_NOTE, REPLACE_WARNING } from "../agentForm/AgentDialog";
import { MODERATOR_PERMISSIONS_LINE } from "../agentForm/AgentForm";
import { roomPromptLine, textBytes } from "../agentForm/promptSize";
import { MODERATOR_ABOUT, MODERATOR_PROMPT } from "../agentForm/rolePresets";
import { firstFreeName } from "./AddModerator";
import { NO_REPO_ACCESS } from "./MemberCard";
import { MembersPanel } from "./MembersPanel";
import { type PanelProps, ROOM_PROPS } from "./testing";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const MODERATOR = member("mod", {
  name: "moderator",
  role: "moderator",
  isModerator: true,
  permissionPreset: "ask",
  model: "model-m",
  effort: "low",
  contextPolicy: "restart",
  promptBytes: 2048,
});

const SETTINGS: AgentSettings = {
  role: "moderator",
  about: "",
  prompt: "Decide each message.",
  model: "model-m",
  effort: "low",
  permissionPreset: "ask",
  contextPolicy: "restart",
  compactThreshold: 75,
};

function renderPanel(change: Partial<PanelProps> = {}) {
  const props: PanelProps = {
    members: [HUMAN, member("impl", { joinedSeq: 2, promptBytes: 1024 }), MODERATOR],
    providers: [provider("provider-a"), provider("provider-b")],
    activity: {},
    onRetry: vi.fn(() => Promise.resolve()),
    ...ROOM_PROPS,
    room: summary({ hasModerator: true, waiting: 3 }),
    onEdit: vi.fn(() => Promise.resolve()),
    readSettings: vi.fn(() => Promise.resolve(SETTINGS)),
    defaults: AGENT_DEFAULTS,
    rules: { listRules: () => Promise.resolve([]), revokeRule: () => Promise.resolve() },
    onSetModerator: vi.fn(() => Promise.resolve()),
    addModeratorOpen: false,
    onAddModeratorClose: vi.fn(),
    ...change,
  };
  const view = render(<MembersPanel {...props} />);
  return {
    ...view,
    props,
    update(next: Partial<PanelProps>) {
      Object.assign(props, next);
      view.rerender(<MembersPanel {...props} />);
    },
  };
}

function card(name: string): HTMLElement {
  return screen.getByRole("article", { name });
}

function more(name: string): HTMLElement {
  const element = card(name).querySelector("details.member-more");
  if (!(element instanceof HTMLElement)) throw new Error("no More");
  return element;
}

describe("the member cards (design-m5 15.2)", () => {
  test("the card of an agent: the one line, the counts, More with the route and the folder", () => {
    renderPanel({
      members: [
        member("impl", {
          role: "implementer",
          model: "model-x",
          effort: "high",
          pendingDeliveries: 2,
          cwd: "/repo/worktrees/impl",
        }),
      ],
    });
    const impl = card("impl");
    expect(impl.querySelector(".member-line")?.textContent).toBe(
      "Role: implementer · Provider: Provider provider-a · Model: model-x · Effort: High",
    );
    expect(within(impl).getByText("Pending deliveries: 2")).toBeTruthy();
    // "More" is folded and holds the route and the working directory.
    const details = more("impl");
    expect((details as HTMLDetailsElement).open).toBe(false);
    expect(within(details).getByText("Subscription login")).toBeTruthy();
    expect(within(details).getByText("/repo/worktrees/impl")).toBeTruthy();
    expect(within(details).queryByText(NO_REPO_ACCESS)).toBeNull();
    // An agent has Remove, not Replace.
    expect(within(impl).getByRole("button", { name: "Remove impl" })).toBeTruthy();
    expect(within(impl).queryByRole("button", { name: /^Replace/ })).toBeNull();
  });

  test("issue #428: More shows the description of an agent, and none when it has none", () => {
    renderPanel({
      members: [
        member("impl", { role: "implementer", about: "Writes the parser.\nRuns the tests." }),
        member("rev", { role: "reviewer" }),
      ],
    });
    const details = more("impl");
    expect(within(details).getByText("About this agent")).toBeTruthy();
    expect(within(details).getByText(/Writes the parser\./).textContent).toBe(
      "Writes the parser.\nRuns the tests.",
    );
    // The card line stays the basic data.
    expect(card("impl").querySelector(".member-line")?.textContent).not.toContain("Writes");
    expect(within(more("rev")).queryByText("About this agent")).toBeNull();
  });

  test("the moderator card: first, the badge, the waiting count, no Remove, Replace, no repository access", () => {
    renderPanel();
    const cards = screen
      .getAllByRole("article")
      .map((item) => item.getAttribute("aria-labelledby"));
    expect(screen.getAllByRole("article")[0]).toBe(card("moderator"));
    expect(cards).toHaveLength(2);
    const mod = card("moderator");
    expect(within(mod).getByText("Moderator")).toBeTruthy();
    expect(within(mod).getByText("Pending deliveries: 0")).toBeTruthy();
    expect(within(mod).getByText("Waiting for a decision: 3")).toBeTruthy();
    expect(within(mod).queryByRole("button", { name: "Remove moderator" })).toBeNull();
    expect(within(mod).getByRole("button", { name: "Replace moderator" })).toBeTruthy();
    expect(within(more("moderator")).getByText(NO_REPO_ACCESS)).toBeTruthy();
    expect(within(mod).queryByText(/Earlier worktree/)).toBeNull();
  });

  test("a moderator with an earlier worktree: the line in More, and no worktree facts", () => {
    renderPanel({
      members: [
        HUMAN,
        {
          ...MODERATOR,
          worktreePath: "/repo/.aichatrooms/worktrees/moderator",
          branch: "aichatrooms/moderator",
        },
      ],
    });
    const details = more("moderator");
    expect(within(details).getByText(NO_REPO_ACCESS)).toBeTruthy();
    expect(
      within(details).getByText(
        "Earlier worktree: /repo/.aichatrooms/worktrees/moderator (branch aichatrooms/moderator). The moderator does not use it, and the app does not delete it.",
      ),
    ).toBeTruthy();
    expect(within(details).queryByText("Branch")).toBeNull();
  });

  test("a closed room: the moderator card offers no Delete worktree (design-m5 13.6)", () => {
    renderPanel({
      room: summary({ hasModerator: true, state: "closed" }),
      members: [
        HUMAN,
        { ...MODERATOR, worktreePath: "/repo/wt/moderator", branch: "aichatrooms/moderator" },
        member("impl", { worktreePath: "/repo/wt/impl", branch: "aichatrooms/impl" }),
      ],
      worktreeStatus: () => new Promise<never>(() => undefined),
    });
    expect(
      within(card("moderator")).queryByRole("button", { name: /Delete the worktree/ }),
    ).toBeNull();
    // An agent of the same closed room still has it (M2).
    expect(
      within(card("impl")).getByRole("button", { name: "Delete the worktree of impl" }),
    ).toBeTruthy();
  });

  test("a closed room: no Replace", () => {
    renderPanel({ room: summary({ hasModerator: true, state: "closed" }) });
    expect(
      within(card("moderator")).queryByRole("button", { name: "Replace moderator" }),
    ).toBeNull();
  });
});

describe("Add agent and Edit open the agent dialog", () => {
  test("Add agent: a modal dialog, the page inert, the size line, the focus back at Cancel", async () => {
    renderPanel();
    const button = screen.getByRole("button", { name: "Add agent" });
    await settle(() => fireEvent.click(button));
    const dialog = screen.getByRole("dialog", { name: "Add agent" });
    expect(button.closest("[inert]")).not.toBeNull();
    // The other prompts: 1024 of impl and 2048 of the moderator.
    expect(within(dialog).getByText("Prompts of the room: 3 of 64 KB.")).toBeTruthy();
    // No session choice without `sessions`: the focus is on Name.
    expect(document.activeElement).toBe(within(dialog).getByLabelText("Name"));
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(button);
  });

  test("Add agent with sessions: the first focus is the Session choice", async () => {
    renderPanel({
      sessions: {
        listSessions: () => Promise.resolve([]),
        describeSession: () => Promise.reject(new CoreError("not_found", "no session")),
      },
    });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const dialog = screen.getByRole("dialog", { name: "Add agent" });
    expect(document.activeElement).toBe(within(dialog).getByLabelText("New session"));
  });

  test("Add agent: a changed field asks before Escape closes", async () => {
    renderPanel();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const dialog = screen.getByRole("dialog", { name: "Add agent" });
    fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "tester" } });
    await settle(() => fireEvent.keyDown(dialog, { key: "Escape" }));
    expect(within(dialog).getByText(DISCARD_QUESTION)).toBeTruthy();
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Discard" })));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("Edit of the moderator: edit_member with the role and the preset kept, no rules list", async () => {
    const onEdit = vi.fn((_id: string, _settings: AgentSettings, _expected: PermissionPreset) =>
      Promise.resolve(),
    );
    renderPanel({ onEdit });
    const edit = within(card("moderator")).getByRole("button", { name: "Edit moderator" });
    await settle(() => fireEvent.click(edit));
    const dialog = screen.getByRole("dialog", { name: "Edit moderator" });
    const box = within(dialog);
    expect(document.activeElement).toBe(box.getByLabelText("Model"));
    expect(box.queryByRole("region", { name: "Always allow rules" })).toBeNull();
    expect(box.queryByLabelText("Role")).toBeNull();
    expect(box.getByText(MODERATOR_PERMISSIONS_LINE)).toBeTruthy();
    expect((box.getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe(SETTINGS.prompt);
    fireEvent.change(box.getByLabelText("Prompt"), { target: { value: "Decide fast." } });
    // Issue #428: the moderator has a description too.
    fireEvent.change(box.getByLabelText("About this agent"), {
      target: { value: "Decides each message." },
    });
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Save" })));
    expect(onEdit).toHaveBeenCalledWith(
      "mod",
      {
        ...SETTINGS,
        about: "Decides each message.",
        prompt: "Decide fast.",
      },
      SETTINGS.permissionPreset,
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(edit);
  });

  test("Edit of a moderator with no preset in its view sends the preset of the read (Ask)", async () => {
    // Phone issue 1.3: the preset comes from `get_member_settings`, not from
    // the view, and it is also the expected preset.
    const onEdit = vi.fn((_id: string, _settings: AgentSettings, _expected: PermissionPreset) =>
      Promise.resolve(),
    );
    renderPanel({
      onEdit,
      members: [HUMAN, { ...MODERATOR, permissionPreset: null }],
    });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit moderator" })));
    const dialog = screen.getByRole("dialog", { name: "Edit moderator" });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save" })));
    expect(onEdit).toHaveBeenCalledWith(
      "mod",
      expect.objectContaining({ permissionPreset: "ask" }),
      "ask",
    );
  });

  test("Edit of an agent: the size line counts the others, not the agent itself", async () => {
    renderPanel({ readSettings: () => Promise.resolve({ ...SETTINGS, prompt: "" }) });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const dialog = screen.getByRole("dialog", { name: "Edit impl" });
    expect(within(dialog).getByText("Prompts of the room: 2 of 64 KB.")).toBeTruthy();
    expect(within(dialog).getByRole("region", { name: "Always allow rules" })).toBeTruthy();
  });
});

describe("Replace moderator", () => {
  async function openReplace(change: Partial<PanelProps> = {}) {
    const view = renderPanel(change);
    const button = within(card("moderator")).getByRole("button", { name: "Replace moderator" });
    await settle(() => fireEvent.click(button));
    return { ...view, button, dialog: screen.getByRole("dialog", { name: "Replace moderator" }) };
  }

  test("starts from the current moderator, with the warning and the focus on Cancel", async () => {
    const { dialog } = await openReplace();
    const box = within(dialog);
    expect(document.activeElement).toBe(box.getByRole("button", { name: "Cancel" }));
    expect(box.getByText(REPLACE_WARNING)).toBeTruthy();
    expect((box.getByLabelText("Name") as HTMLInputElement).value).toBe("moderator");
    expect((box.getByLabelText("Name") as HTMLInputElement).readOnly).toBe(true);
    expect((box.getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe(SETTINGS.prompt);
  });

  test("sends onSetModerator with the new provider and closes", async () => {
    const onSetModerator = vi.fn((_moderator: NewModerator) => Promise.resolve());
    const { dialog, button } = await openReplace({ onSetModerator });
    const box = within(dialog);
    fireEvent.change(box.getByLabelText("Provider"), { target: { value: "provider-b" } });
    // Issue #428 (review of PR #430): the typed description reaches the core.
    fireEvent.change(box.getByLabelText("About this agent"), {
      target: { value: "Keeps the room on the brief." },
    });
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Replace moderator" })));
    expect(onSetModerator).toHaveBeenCalledWith({
      name: "moderator",
      settings: {
        provider: "provider-b",
        model: null,
        effort: null,
        about: "Keeps the room on the brief.",
        prompt: SETTINGS.prompt,
        contextPolicy: "restart",
        compactThreshold: 75,
      },
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(button);
  });

  test("issue #439: the provider as the first choice, with the event order of a browser, reaches onSetModerator", async () => {
    const onSetModerator = vi.fn((_moderator: NewModerator) => Promise.resolve());
    const { dialog } = await openReplace({ onSetModerator });
    const box = within(dialog);
    const select = box.getByLabelText("Provider") as HTMLSelectElement;
    await chooseOption(select, "provider-b");
    expect(select.value).toBe("provider-b");
    // The model stays at the default of the CLI, as the owner left it.
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Replace moderator" })));
    expect(onSetModerator).toHaveBeenCalledTimes(1);
    expect(onSetModerator.mock.calls[0]?.[0].settings.provider).toBe("provider-b");
  });

  test("the NotImplemented answer of the core (until issue 3.1) shows in the dialog", async () => {
    const onSetModerator = vi.fn(() =>
      Promise.reject(new CoreError("internal", "the hub step set_moderator is not implemented")),
    );
    const { dialog } = await openReplace({ onSetModerator });
    await settle(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: "Replace moderator" })),
    );
    expect(within(dialog).getByRole("alert").textContent).toBe(
      "The moderator was not replaced: the hub step set_moderator is not implemented",
    );
    expect(screen.getByRole("dialog", { name: "Replace moderator" })).toBe(dialog);
  });
});

const NO_MODERATOR: MemberView[] = [
  HUMAN,
  member("impl", { promptBytes: 100 }),
  member("moderator", { removed: true }),
];

/** The room view of issue 3.3: a banner button that opens the dialog and goes away after the add. */
function BannerPage(props: {
  onSetModerator: (moderator: NewModerator) => Promise<void>;
}): JSX.Element {
  const [hasModerator, setHasModerator] = useState(false);
  const [open, setOpen] = useState(false);
  return (
    <div>
      {!hasModerator && (
        <button type="button" onClick={() => setOpen(true)}>
          Banner: Add moderator
        </button>
      )}
      <MembersPanel
        members={NO_MODERATOR}
        providers={[provider("provider-a")]}
        activity={{}}
        onRetry={() => Promise.resolve()}
        {...ROOM_PROPS}
        room={summary({ hasModerator })}
        defaults={AGENT_DEFAULTS}
        onSetModerator={async (moderator) => {
          await props.onSetModerator(moderator);
          setHasModerator(true);
        }}
        addModeratorOpen={open}
        onAddModeratorClose={() => setOpen(false)}
      />
    </div>
  );
}

describe("Add moderator", () => {
  test("the first free name", () => {
    expect(firstFreeName([])).toBe("moderator");
    expect(firstFreeName(["moderator"])).toBe("moderator-2");
    expect(firstFreeName(["moderator", "moderator-2", "impl"])).toBe("moderator-3");
  });

  test("addModeratorOpen opens the dialog; Add moderator sends onSetModerator and closes", async () => {
    const onSetModerator = vi.fn((_moderator: NewModerator) => Promise.resolve());
    const onAddModeratorClose = vi.fn();
    const view = renderPanel({
      members: NO_MODERATOR,
      room: summary({ hasModerator: false }),
      onSetModerator,
      onAddModeratorClose,
    });
    expect(screen.queryByRole("dialog")).toBeNull();
    await settle(() => view.update({ addModeratorOpen: true }));
    const dialog = screen.getByRole("dialog", { name: "Add moderator" });
    const box = within(dialog);
    expect(document.activeElement).toBe(box.getByLabelText("Provider"));
    // A removed member keeps its name: the first free name is moderator-2.
    expect((box.getByLabelText("Name") as HTMLInputElement).value).toBe("moderator-2");
    expect(box.getByText(REMOVED_NAME_NOTE)).toBeTruthy();
    // The prompt of impl and the default prompt of the moderator.
    expect(box.getByText(roomPromptLine(100 + textBytes(MODERATOR_PROMPT)))).toBeTruthy();
    // The default description of a new moderator, then a typed one.
    expect((box.getByLabelText("About this agent") as HTMLTextAreaElement).value).toBe(
      MODERATOR_ABOUT,
    );
    fireEvent.change(box.getByLabelText("About this agent"), {
      target: { value: "Decides each message." },
    });
    await settle(() => fireEvent.click(box.getByRole("button", { name: "Add moderator" })));
    expect(onSetModerator).toHaveBeenCalledWith({
      name: "moderator-2",
      settings: {
        provider: "provider-a",
        model: null,
        effort: null,
        about: "Decides each message.",
        prompt: MODERATOR_PROMPT,
        // The defaults of the user, sent explicitly (review of PR #418).
        contextPolicy: AGENT_DEFAULTS.moderatorPolicy,
        compactThreshold: AGENT_DEFAULTS.compactThreshold,
      },
    });
    expect(onAddModeratorClose).toHaveBeenCalledTimes(1);
  });

  test("the focus returns to the banner button at Cancel, and to the heading after an add", async () => {
    render(<BannerPage onSetModerator={() => Promise.resolve()} />);
    const banner = screen.getByRole("button", { name: "Banner: Add moderator" });
    banner.focus();
    await settle(() => fireEvent.click(banner));
    let dialog = screen.getByRole("dialog", { name: "Add moderator" });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })));
    expect(document.activeElement).toBe(banner);
    // An add: the banner goes away, so the focus goes to the heading.
    await settle(() => fireEvent.click(banner));
    dialog = screen.getByRole("dialog", { name: "Add moderator" });
    await settle(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: "Add moderator" })),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(banner.isConnected).toBe(false);
    expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Room members" }));
  });

  test("Cancel calls onAddModeratorClose", async () => {
    const onAddModeratorClose = vi.fn();
    renderPanel({
      members: NO_MODERATOR,
      room: summary({ hasModerator: false }),
      addModeratorOpen: true,
      onAddModeratorClose,
    });
    const dialog = screen.getByRole("dialog", { name: "Add moderator" });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })));
    expect(onAddModeratorClose).toHaveBeenCalledTimes(1);
  });

  test("the role default of moderator fills the provider", async () => {
    renderPanel({
      members: NO_MODERATOR,
      room: summary({ hasModerator: false }),
      addModeratorOpen: true,
      defaults: {
        ...AGENT_DEFAULTS,
        roles: { moderator: { provider: "provider-b", model: null, effort: null } },
      },
    });
    await settle();
    const dialog = screen.getByRole("dialog", { name: "Add moderator" });
    expect((within(dialog).getByLabelText("Provider") as HTMLSelectElement).value).toBe(
      "provider-b",
    );
  });

  test("a room with a moderator, or a closed room, shows no dialog and clears the state", async () => {
    const onAddModeratorClose = vi.fn();
    renderPanel({ addModeratorOpen: true, onAddModeratorClose });
    await settle();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(onAddModeratorClose).toHaveBeenCalledTimes(1);
  });
});
