// The M3 parts of the members panel (PRD 11.4, F4, F5; docs/design-m3.md,
// sections 8, 9.4, 10 and 13.4): the context meter, Stop turn, Compact,
// Restart with handoff, Start fresh, Edit and Transcript.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { CapabilityView } from "../../bindings/CapabilityView";
import type { MemberView } from "../../bindings/MemberView";
import { CoreError } from "../../core/errors";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import { deferred, HUMAN, member, provider, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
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

  test("stale after a compaction", () => {
    renderPanel({ members: only({ context: { ...REPORT, stale: true } }) });
    expect(within(card("impl")).getByText("Stale")).toBeTruthy();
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
      onStartFresh: () => Promise.reject(new CoreError("conflict", "the member is not in error")),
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
  test("Transcript opens the drawer of the member", () => {
    const onOpenTranscript = vi.fn();
    renderPanel({ onOpenTranscript });
    fireEvent.click(screen.getByRole("button", { name: "Open the transcript of impl" }));
    expect(onOpenTranscript).toHaveBeenCalledWith("impl");
  });

  test("Edit opens the agent form with the values of the member and saves the settings", async () => {
    const onEdit = vi.fn(() => Promise.resolve());
    const withPrompt = {
      ...member("impl", { role: "implementer", compactThreshold: 80 }),
      prompt: "Fix bugs.",
    };
    renderPanel({ members: [HUMAN, withPrompt], onEdit });
    fireEvent.click(screen.getByRole("button", { name: "Edit impl" }));
    const form = screen.getByRole("region", { name: "Edit impl" });
    const role = within(form).getByLabelText("Role") as HTMLInputElement;
    expect(role.value).toBe("implementer");
    expect((within(form).getByLabelText("Prompt") as HTMLTextAreaElement).value).toBe("Fix bugs.");
    fireEvent.change(role, { target: { value: "reviewer" } });
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Save" })));
    expect(onEdit).toHaveBeenCalledWith("impl", {
      role: "reviewer",
      prompt: "Fix bugs.",
      model: null,
      effort: null,
      permissionPreset: "full_auto",
      contextPolicy: "compact",
      compactThreshold: 80,
    });
    expect(screen.queryByRole("region", { name: "Edit impl" })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Edit impl" }));
  });

  test("with no prompt from the core, Save needs the full prompt", async () => {
    const onEdit = vi.fn(() => Promise.resolve());
    renderPanel({ onEdit });
    fireEvent.click(screen.getByRole("button", { name: "Edit impl" }));
    const form = screen.getByRole("region", { name: "Edit impl" });
    expect(within(form).getByText(/cannot show the current prompt/)).toBeTruthy();
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Save" })));
    expect(onEdit).not.toHaveBeenCalled();
    expect(within(form).getByText("Enter the prompt of the agent.")).toBeTruthy();
    fireEvent.change(within(form).getByLabelText("Prompt"), { target: { value: "New prompt." } });
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Save" })));
    expect(onEdit).toHaveBeenCalledWith("impl", expect.objectContaining({ prompt: "New prompt." }));
  });

  test("a refusal of Edit keeps the form with the text", async () => {
    const withPrompt = { ...member("impl"), prompt: "p" };
    renderPanel({
      members: [HUMAN, withPrompt],
      onEdit: () => Promise.reject(new CoreError("invalid", "the room is closed")),
    });
    fireEvent.click(screen.getByRole("button", { name: "Edit impl" }));
    const form = screen.getByRole("region", { name: "Edit impl" });
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Save" })));
    expect(screen.getByRole("region", { name: "Edit impl" })).toBeTruthy();
    expect(screen.getByRole("alert").textContent).toBe(
      "The agent was not changed: the room is closed",
    );
  });

  test("the Edit form closes when the member is removed", () => {
    const { update } = renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Edit impl" }));
    expect(screen.getByRole("region", { name: "Edit impl" })).toBeTruthy();
    update({ members: only({ removed: true }) });
    expect(screen.queryByRole("region", { name: "Edit impl" })).toBeNull();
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
