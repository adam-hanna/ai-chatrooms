// The M3 parts of the members panel (PRD 11.4, F4, F5; docs/design-m3.md,
// sections 8, 9.4, 10 and 13.4): the context meter, Stop turn, Compact,
// Restart with handoff, Start fresh, Edit and Transcript.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { CapabilityView } from "../../bindings/CapabilityView";
import type { MemberView } from "../../bindings/MemberView";
import type { NewMember } from "../../bindings/NewMember";
import { CoreError } from "../../core/errors";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import { deferred, HUMAN, member, provider, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { AGENT_ROLE_PRESETS } from "../agentForm/rolePresets";
import { KEEP_NOTE } from "./contextText";
import { MembersPanel } from "./MembersPanel";
import { type PanelProps, ROOM_PROPS } from "./testing";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const ALL_ON: CapabilityView = {
  compact: true,
  compactKeep: true,
  setModelLive: true,
  contextUsage: true,
  permissionRequests: true,
  listSessions: true,
  interrupt: true,
  steer: false,
};

function renderPanel(change: Partial<PanelProps> = {}) {
  const props: PanelProps = {
    members: [HUMAN, member("impl")],
    providers: [provider("provider-a", { capabilities: ALL_ON })],
    activity: {},
    onRetry: vi.fn(() => Promise.resolve()),
    ...ROOM_PROPS,
    onCompact: vi.fn(() => Promise.resolve()),
    onRestart: vi.fn(() => Promise.resolve()),
    onStopTurn: vi.fn(() => Promise.resolve()),
    onStartFresh: vi.fn(() => Promise.resolve()),
    onEdit: vi.fn(() => Promise.resolve()),
    readSettings: () => new Promise<never>(() => undefined),
    onOpenTranscript: vi.fn(),
    defaults: AGENT_DEFAULTS,
    sessions: {
      listSessions: () => Promise.resolve([]),
      describeSession: () => Promise.reject(new CoreError("not_found", "no session")),
    },
    rules: { listRules: () => Promise.resolve([]), revokeRule: () => Promise.resolve() },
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

function only(change: Partial<MemberView>): MemberView[] {
  return [HUMAN, member("impl", change)];
}

const REPORT = { tokens: 150_000, window: 200_000, stale: false, at: 1 };

describe("the context meter", () => {
  test("percent and tokens with a window, with a meter element", () => {
    renderPanel({ members: only({ context: REPORT, compactThreshold: 80 }) });
    const box = card("impl");
    expect(within(box).getByText("75% (150k of 200k tokens)")).toBeTruthy();
    const meter = within(box).getByRole("meter", { name: "Context of impl" });
    expect(meter.getAttribute("max")).toBe("200000");
    expect(meter.getAttribute("value")).toBe("150000");
    expect(meter.getAttribute("high")).toBe("160000");
  });

  test("tokens only with no window: no percent and no meter element", () => {
    renderPanel({ members: only({ context: { ...REPORT, window: null } }) });
    const box = card("impl");
    expect(within(box).getByText("150k tokens")).toBeTruthy();
    expect(within(box).queryByRole("meter")).toBeNull();
    expect(within(box).queryByText(/%/)).toBeNull();
  });

  test("not reported with no report", () => {
    renderPanel();
    expect(within(card("impl")).getByText("Not reported")).toBeTruthy();
  });

  test("not reported when the provider does not report its context", () => {
    renderPanel({
      members: only({ context: REPORT }),
      providers: [provider("provider-a", { capabilities: { ...ALL_ON, contextUsage: false } })],
    });
    expect(within(card("impl")).getByText("Not reported")).toBeTruthy();
  });

  test("stale after a compaction: the old value as old, the note, and no bar (#458)", () => {
    const stale = { ...REPORT, tokens: 164_000, stale: true };
    const { update } = renderPanel({ members: only({ context: stale }) });
    let box = card("impl");
    expect(within(box).getByText("Compacted. Was 82% (164k tokens).")).toBeTruthy();
    expect(
      within(box).getByText("The new value comes with the next report of the agent."),
    ).toBeTruthy();
    expect(within(box).queryByRole("meter")).toBeNull();
    expect(within(box).queryByText(/of 200k tokens/)).toBeNull();
    // Tokens with no window.
    update({ members: only({ context: { ...stale, window: null } }) });
    box = card("impl");
    expect(within(box).getByText("Compacted. Was 164k tokens.")).toBeTruthy();
    expect(
      within(box).getByText("The new value comes with the next report of the agent."),
    ).toBeTruthy();
    // The new value: the current value, the bar, and no note.
    update({ members: only({ context: { ...REPORT, tokens: 40_000 } }) });
    box = card("impl");
    expect(within(box).getByText("20% (40k of 200k tokens)")).toBeTruthy();
    expect(within(box).getByRole("meter", { name: "Context of impl" })).toBeTruthy();
    expect(
      within(box).queryByText("The new value comes with the next report of the agent."),
    ).toBeNull();
    expect(within(box).queryByText(/Compacted/)).toBeNull();
  });

  test("a queued compaction, and when it runs", () => {
    const { update } = renderPanel({ members: only({ state: "running", queued: "compact" }) });
    expect(
      within(card("impl")).getByText("Compaction queued: runs after the current turn"),
    ).toBeTruthy();
    update({
      members: only({
        state: "held",
        hold: { reason: "room_paused", until: null },
        queued: "restart",
      }),
    });
    expect(
      within(card("impl")).getByText("Restart with handoff queued: runs when the room resumes"),
    ).toBeTruthy();
  });

  test("compacting", () => {
    renderPanel({ members: only({ state: "compacting", context: REPORT }) });
    expect(within(card("impl")).getByText("Compacting…")).toBeTruthy();
  });
});

describe("the actions follow the state and the capabilities", () => {
  const names = (box: HTMLElement) =>
    within(box)
      .queryAllByRole("button")
      .map((button) => button.textContent);

  test("idle: Compact, Restart with handoff, Edit, Transcript and Remove; no Stop turn", () => {
    renderPanel();
    expect(names(card("impl"))).toEqual([
      "Compact",
      "Restart with handoff",
      "Edit",
      "Transcript",
      "Remove",
    ]);
  });

  test("Stop turn in running and in needs_approval only", () => {
    const { update } = renderPanel({ members: only({ state: "running" }) });
    expect(
      within(card("impl")).getByRole("button", { name: "Stop the turn of impl" }),
    ).toBeTruthy();
    update({ members: only({ state: "needs_approval" }) });
    expect(
      within(card("impl")).getByRole("button", { name: "Stop the turn of impl" }),
    ).toBeTruthy();
    for (const state of ["idle", "held", "compacting", "error", "starting", "stopped"] as const) {
      update({ members: only({ state }) });
      expect(
        within(card("impl")).queryByRole("button", { name: "Stop the turn of impl" }),
      ).toBeNull();
    }
  });

  test("no capability: no Compact and no Stop turn", () => {
    renderPanel({
      members: only({ state: "running" }),
      providers: [provider("provider-a")],
    });
    const box = card("impl");
    expect(within(box).queryByRole("button", { name: /^Compact/ })).toBeNull();
    expect(within(box).queryByRole("button", { name: /^Stop/ })).toBeNull();
    expect(
      within(box).getByRole("button", { name: "Restart impl with a handoff note" }),
    ).toBeTruthy();
  });

  test("Start fresh in error only", () => {
    const { update } = renderPanel({ members: only({ state: "error" }) });
    expect(within(card("impl")).getByRole("button", { name: "Start impl fresh" })).toBeTruthy();
    expect(within(card("impl")).queryByRole("button", { name: /^Compact/ })).toBeNull();
    update({ members: only({ state: "idle" }) });
    expect(within(card("impl")).queryByRole("button", { name: "Start impl fresh" })).toBeNull();
  });

  test("a closed room keeps only Transcript of the M3 actions", () => {
    renderPanel({ room: summary({ state: "closed" }), members: only({ state: "running" }) });
    expect(names(card("impl"))).toEqual(["Transcript", "Remove"]);
  });

  test("no call: no action", () => {
    renderPanel({
      members: only({ state: "running" }),
      onCompact: undefined,
      onRestart: undefined,
      onStopTurn: undefined,
      onStartFresh: undefined,
      onEdit: undefined,
      onOpenTranscript: undefined,
    });
    expect(names(card("impl"))).toEqual(["Remove"]);
  });
});

describe("Stop turn", () => {
  test("sends stop_turn, and is busy until the reply", async () => {
    const reply = deferred<void>();
    const onStopTurn = vi.fn(() => reply.promise);
    renderPanel({ members: only({ state: "needs_approval" }), onStopTurn });
    const button = screen.getByRole("button", { name: "Stop the turn of impl" });
    fireEvent.click(button);
    expect(onStopTurn).toHaveBeenCalledWith("impl");
    expect(button.textContent).toBe("Stopping…");
    fireEvent.click(button);
    expect(onStopTurn).toHaveBeenCalledTimes(1);
    await settle(() => reply.resolve());
    expect(button.textContent).toBe("Stop turn");
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("a refusal shows its text, also after the button went away", async () => {
    const reply = deferred<void>();
    const { update } = renderPanel({
      members: only({ state: "running" }),
      onStopTurn: () => reply.promise,
    });
    fireEvent.click(screen.getByRole("button", { name: "Stop the turn of impl" }));
    update({ members: only({ state: "idle" }) });
    await settle(() => reply.reject(new CoreError("invalid", "the member is not running")));
    expect(screen.getByRole("alert").textContent).toBe(
      "Stop turn failed: the member is not running",
    );
  });
});

describe("Compact", () => {
  test("the dialog sends the keep text, and closes after the reply", async () => {
    const onCompact = vi.fn(() => Promise.resolve());
    renderPanel({ onCompact });
    fireEvent.click(screen.getByRole("button", { name: "Compact the context of impl" }));
    const dialog = screen.getByRole("form", { name: "Compact the context of impl" });
    expect(within(dialog).queryByText(KEEP_NOTE)).toBeNull();
    const field = within(dialog).getByLabelText("What to keep (optional)");
    expect(document.activeElement).toBe(field);
    fireEvent.change(field, { target: { value: "the parser plan" } });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Compact" })));
    expect(onCompact).toHaveBeenCalledWith("impl", "the parser plan");
    expect(screen.queryByRole("form", { name: "Compact the context of impl" })).toBeNull();
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Compact the context of impl" }),
    );
  });

  test("an empty keep text sends null", async () => {
    const onCompact = vi.fn(() => Promise.resolve());
    renderPanel({ onCompact });
    fireEvent.click(screen.getByRole("button", { name: "Compact the context of impl" }));
    const dialog = screen.getByRole("form", { name: "Compact the context of impl" });
    fireEvent.change(within(dialog).getByLabelText("What to keep (optional)"), {
      target: { value: "  \n " },
    });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Compact" })));
    expect(onCompact).toHaveBeenCalledWith("impl", null);
  });

  test("the keep note for a provider with compactKeep: false", () => {
    renderPanel({
      providers: [provider("provider-a", { capabilities: { ...ALL_ON, compactKeep: false } })],
    });
    fireEvent.click(screen.getByRole("button", { name: "Compact the context of impl" }));
    const dialog = screen.getByRole("form", { name: "Compact the context of impl" });
    expect(within(dialog).getByText(KEEP_NOTE)).toBeTruthy();
  });

  test("a refusal keeps the dialog open with the text", async () => {
    renderPanel({
      onCompact: () => Promise.reject(new CoreError("invalid", "unsupported: no compaction")),
    });
    fireEvent.click(screen.getByRole("button", { name: "Compact the context of impl" }));
    const dialog = screen.getByRole("form", { name: "Compact the context of impl" });
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Compact" })));
    expect(screen.getByRole("form", { name: "Compact the context of impl" })).toBeTruthy();
    expect(screen.getByRole("alert").textContent).toBe(
      "Compact failed: unsupported: no compaction",
    );
  });

  test("Escape closes the dialog", () => {
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Compact the context of impl" }));
    const dialog = screen.getByRole("form", { name: "Compact the context of impl" });
    fireEvent.keyDown(within(dialog).getByLabelText("What to keep (optional)"), { key: "Escape" });
    expect(screen.queryByRole("form", { name: "Compact the context of impl" })).toBeNull();
  });
});

describe("Restart with handoff and Start fresh", () => {
  test("Restart asks, then sends restart_member", async () => {
    const onRestart = vi.fn(() => Promise.resolve());
    renderPanel({ onRestart });
    fireEvent.click(screen.getByRole("button", { name: "Restart impl with a handoff note" }));
    const question = screen.getByRole("group", { name: "Restart impl with a handoff note" });
    expect(onRestart).not.toHaveBeenCalled();
    await settle(() => fireEvent.click(within(question).getByRole("button", { name: "Restart" })));
    expect(onRestart).toHaveBeenCalledWith("impl");
    expect(screen.queryByRole("group", { name: "Restart impl with a handoff note" })).toBeNull();
  });

  test("the questions of Restart and Start fresh put the focus on Cancel", () => {
    const { update } = renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Restart impl with a handoff note" }));
    const restart = screen.getByRole("group", { name: "Restart impl with a handoff note" });
    expect(document.activeElement).toBe(within(restart).getByRole("button", { name: "Cancel" }));
    fireEvent.click(within(restart).getByRole("button", { name: "Cancel" }));
    update({ members: only({ state: "error" }) });
    fireEvent.click(screen.getByRole("button", { name: "Start impl fresh" }));
    const fresh = screen.getByRole("group", { name: "Start impl fresh" });
    expect(document.activeElement).toBe(within(fresh).getByRole("button", { name: "Cancel" }));
  });

  test("Cancel sends nothing", () => {
    const onRestart = vi.fn(() => Promise.resolve());
    renderPanel({ onRestart });
    fireEvent.click(screen.getByRole("button", { name: "Restart impl with a handoff note" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onRestart).not.toHaveBeenCalled();
  });

  test("Start fresh asks, says that the context is lost, then sends start_fresh", async () => {
    const onStartFresh = vi.fn(() => Promise.resolve());
    renderPanel({ members: only({ state: "error" }), onStartFresh });
    fireEvent.click(screen.getByRole("button", { name: "Start impl fresh" }));
    const question = screen.getByRole("group", { name: "Start impl fresh" });
    expect(question.textContent).toContain("the context of that session is lost");
    await settle(() =>
      fireEvent.click(within(question).getByRole("button", { name: "Start fresh" })),
    );
    expect(onStartFresh).toHaveBeenCalledWith("impl");
  });

  test("a refusal of Start fresh shows its text", async () => {
    renderPanel({
      members: only({ state: "error" }),
      onStartFresh: () => Promise.reject(new CoreError("invalid", "the member is not in error")),
    });
    fireEvent.click(screen.getByRole("button", { name: "Start impl fresh" }));
    const question = screen.getByRole("group", { name: "Start impl fresh" });
    await settle(() =>
      fireEvent.click(within(question).getByRole("button", { name: "Start fresh" })),
    );
    expect(screen.getByRole("alert").textContent).toBe(
      "Start fresh failed: the member is not in error",
    );
  });

  test("the question closes when its action goes away", () => {
    const { update } = renderPanel({ members: only({ state: "error" }) });
    fireEvent.click(screen.getByRole("button", { name: "Start impl fresh" }));
    update({ members: only({ state: "idle" }) });
    expect(screen.queryByRole("group", { name: "Start impl fresh" })).toBeNull();
  });
});

describe("Transcript and Edit", () => {
  const SETTINGS: AgentSettings = {
    role: "implementer",
    about: "",
    prompt: "Fix bugs.",
    model: null,
    effort: null,
    permissionPreset: "full_auto",
    contextPolicy: "compact",
    compactThreshold: 80,
  };

  // #459 (docs/design-agent-view.md, A2).
  test("Open in window opens the agent window of the member, and shows a failure", async () => {
    const onOpenWindow = vi.fn(() => Promise.reject(new CoreError("internal", "no window")));
    renderPanel({ onOpenWindow });
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: "Open the window of impl" })),
    );
    expect(onOpenWindow).toHaveBeenCalledWith("impl");
    expect(screen.getByRole("alert").textContent).toBe("The window could not open: no window");
  });

  test("no Open in window without the call", () => {
    renderPanel();
    expect(screen.queryByRole("button", { name: "Open the window of impl" })).toBeNull();
  });

  test("Transcript opens the drawer of the member", () => {
    const onOpenTranscript = vi.fn();
    renderPanel({ onOpenTranscript });
    fireEvent.click(screen.getByRole("button", { name: "Open the transcript of impl" }));
    expect(onOpenTranscript).toHaveBeenCalledWith("impl");
  });

  test("Edit reads the current prompt first; the form and Save come after the read", async () => {
    const read = deferred<AgentSettings>();
    const readSettings = vi.fn(() => read.promise);
    const onEdit = vi.fn(() => Promise.resolve());
    renderPanel({ members: only({ compactThreshold: 80 }), readSettings, onEdit });
    fireEvent.click(screen.getByRole("button", { name: "Edit impl" }));
    const reading = screen.getByRole("dialog", { name: "Edit impl" });
    expect(readSettings).toHaveBeenCalledWith("impl");
    expect(within(reading).getByText("Reading the settings of the agent…")).toBeTruthy();
    expect(within(reading).queryByRole("button", { name: "Save" })).toBeNull();
    await settle(() => read.resolve(SETTINGS));
    // M5: the agent dialog replaces the dialog of the read.
    const form = screen.getByRole("dialog", { name: "Edit impl" });
    // The first focus of Edit is Role (design-m5 15.2).
    expect(document.activeElement).toBe(within(form).getByLabelText("Role"));
    expect((within(form).getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("Fix bugs.");
    const role = within(form).getByLabelText("Role") as HTMLInputElement;
    fireEvent.change(role, { target: { value: " reviewer of code " } });
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Save" })));
    // The role goes as the user typed it (#293): no trim.
    expect(onEdit).toHaveBeenCalledWith("impl", {
      ...SETTINGS,
      role: " reviewer of code ",
    });
    expect(screen.queryByRole("dialog", { name: "Edit impl" })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Edit impl" }));
  });

  test("a failed read shows its text and can be tried again; Save is not offered", async () => {
    let calls = 0;
    const readSettings = vi.fn(() => {
      calls += 1;
      return calls === 1
        ? Promise.reject(new CoreError("not_found", "no such member"))
        : Promise.resolve(SETTINGS);
    });
    renderPanel({ readSettings });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const failed = screen.getByRole("dialog", { name: "Edit impl" });
    expect(within(failed).getByRole("alert").textContent).toBe(
      "The settings of the agent could not be read: no such member",
    );
    expect(within(failed).queryByRole("button", { name: "Save" })).toBeNull();
    await settle(() => fireEvent.click(within(failed).getByRole("button", { name: "Try again" })));
    const form = screen.getByRole("dialog", { name: "Edit impl" });
    expect((within(form).getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("Fix bugs.");
  });

  test("a preset role keeps the prompt; Use the preset prompt replaces it on request", async () => {
    const onEdit = vi.fn(() => Promise.resolve());
    const readSettings = () => Promise.resolve({ ...SETTINGS, prompt: "" });
    renderPanel({ readSettings, onEdit });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const form = screen.getByRole("dialog", { name: "Edit impl" });
    const preset = AGENT_ROLE_PRESETS[0];
    if (preset === undefined) throw new Error("no role preset");
    fireEvent.change(within(form).getByLabelText("Role"), { target: { value: preset.role } });
    const prompt = within(form).getByLabelText("Prompt") as HTMLTextAreaElement;
    expect(prompt.value).toBe("");
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Save" })));
    expect(onEdit).toHaveBeenLastCalledWith("impl", expect.objectContaining({ prompt: "" }));
  });

  test("Use the preset prompt puts the prompt of the preset role into the form", async () => {
    const onEdit = vi.fn(() => Promise.resolve());
    renderPanel({ readSettings: () => Promise.resolve(SETTINGS), onEdit });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const form = screen.getByRole("dialog", { name: "Edit impl" });
    const preset = AGENT_ROLE_PRESETS.find((item) => item.role !== SETTINGS.role);
    if (preset === undefined) throw new Error("no role preset");
    fireEvent.change(within(form).getByLabelText("Role"), { target: { value: preset.role } });
    expect((within(form).getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("Fix bugs.");
    fireEvent.click(
      within(form).getByRole("button", { name: `Use the preset prompt of ${preset.role}` }),
    );
    expect((within(form).getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe(
      preset.prompt,
    );
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Save" })));
    expect(onEdit).toHaveBeenCalledWith(
      "impl",
      // The prompt goes as the form has it (#293): no trim.
      expect.objectContaining({ role: preset.role, prompt: preset.prompt }),
    );
  });

  test("an agent with no stored preset shows Full auto, and a save keeps it", async () => {
    const onEdit = vi.fn(() => Promise.resolve());
    renderPanel({
      members: only({ permissionPreset: null }),
      readSettings: () => Promise.resolve(SETTINGS),
      onEdit,
    });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const form = screen.getByRole("dialog", { name: "Edit impl" });
    expect((within(form).getByLabelText("Permission preset") as HTMLSelectElement).value).toBe(
      "full_auto",
    );
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Save" })));
    expect(onEdit).toHaveBeenCalledWith(
      "impl",
      expect.objectContaining({ permissionPreset: "full_auto" }),
    );
  });

  test("a refusal of Edit keeps the form with the text", async () => {
    renderPanel({
      readSettings: () => Promise.resolve(SETTINGS),
      onEdit: () => Promise.reject(new CoreError("invalid", "the room is closed")),
    });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    const form = screen.getByRole("dialog", { name: "Edit impl" });
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Save" })));
    expect(screen.getByRole("dialog", { name: "Edit impl" })).toBeTruthy();
    expect(screen.getByRole("alert").textContent).toBe(
      "The agent was not changed: the room is closed",
    );
  });

  test("no Edit without the read of the settings", () => {
    renderPanel({ readSettings: undefined });
    expect(screen.queryByRole("button", { name: "Edit impl" })).toBeNull();
  });

  test("the Edit form closes when the member is removed", async () => {
    const { update } = renderPanel({ readSettings: () => Promise.resolve(SETTINGS) });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Edit impl" })));
    expect(screen.getByRole("dialog", { name: "Edit impl" })).toBeTruthy();
    update({ members: only({ removed: true }) });
    expect(screen.queryByRole("dialog", { name: "Edit impl" })).toBeNull();
  });
});

describe("Add agent and the defaults", () => {
  async function add(
    defaults: PanelProps["defaults"],
    later?: PanelProps["defaults"],
    defaultsFailed = false,
  ) {
    const onAddAgent = vi.fn((_member: NewMember) => Promise.resolve());
    const { update } = renderPanel({ defaults, onAddAgent, defaultsFailed });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Add agent" })));
    const form = within(screen.getByRole("dialog", { name: "Add agent" }));
    const note = form.queryByText(/defaults for new agents could not be read/);
    if (later !== undefined) {
      await settle(() => update({ defaults: later }));
    }
    fireEvent.change(form.getByLabelText("Name"), { target: { value: "tester" } });
    await settle(() => fireEvent.click(form.getByRole("button", { name: "Add agent" })));
    return { agent: onAddAgent.mock.calls[0]?.[0].agent, note };
  }

  test("during the first read, a new agent gets Edit in worktree, with no note", async () => {
    const { agent, note } = await add(undefined);
    expect(note).toBeNull();
    expect(agent).toMatchObject({ permissionPreset: "edit_worktree" });
  });

  test("after a failed read, a new agent gets Edit in worktree, and the form says so", async () => {
    const { agent, note } = await add(undefined, undefined, true);
    expect(note).not.toBeNull();
    expect(agent).toMatchObject({
      permissionPreset: "edit_worktree",
      contextPolicy: "compact",
      compactThreshold: 75,
    });
  });

  test("the defaults that come after the form opened apply", async () => {
    const later = { ...AGENT_DEFAULTS, permissionPreset: "ask" as const, compactThreshold: 60 };
    const { agent } = await add(undefined, later);
    expect(agent).toMatchObject({ permissionPreset: "ask", compactThreshold: 60 });
  });

  test("the defaults of the settings page apply, with the worker policy", async () => {
    const { agent, note } = await add({ ...AGENT_DEFAULTS, workerPolicy: "manual" });
    expect(note).toBeNull();
    expect(agent).toMatchObject({ permissionPreset: "edit_worktree", contextPolicy: "manual" });
  });
});

describe("hostile text", () => {
  test("a name with markup shows as text in the actions", () => {
    const name = '<img src=x onerror="alert(1)">';
    renderPanel({ members: [HUMAN, member("impl", { name, state: "error" })] });
    fireEvent.click(screen.getByRole("button", { name: `Start ${name} fresh` }));
    expect(document.querySelector("img")).toBeNull();
    expect(screen.getByRole("group", { name: `Start ${name} fresh` }).textContent).toContain(name);
  });
});
