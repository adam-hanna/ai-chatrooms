// The M3 props of RoomView (docs/design-m3.md, sections 13.3 to 13.5): the
// member calls of MembersPanel, the switch "Chat" and "Agents"
// (docs/design-agent-view.md, section 3.1) and "Message this agent". This test
// checks the props that RoomView gives, not the output of the parts.

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import type { RoomCache } from "../../state/reducer";
import { HUMAN, member, messages, provider, summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { RoomView, type RoomViewProps } from "./RoomView";
import { fakeRoomCalls, resetSeen, seen } from "./testDoubles";

vi.mock("../timeline/Timeline", async () => ({
  Timeline: (await import("./testDoubles")).TimelineDouble,
}));
vi.mock("../composer/Composer", async () => ({
  Composer: (await import("./testDoubles")).ComposerDouble,
}));
vi.mock("../members/MembersPanel", async () => ({
  MembersPanel: (await import("./testDoubles")).MembersPanelDouble,
}));
vi.mock("../agentView/AgentView", async () => ({
  AgentView: (await import("./testDoubles")).AgentViewDouble,
}));

beforeEach(() => {
  resetSeen();
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function cache(): RoomCache {
  return {
    members: { human: HUMAN, impl: member("impl"), rev: member("rev") },
    messages: messages(1, 3),
    activity: { impl: { turnId: "t", text: "Working", tool: null } },
    stale: false,
    events: [],
    eventsFromStart: true,
  };
}

function renderRoom(change: Partial<RoomViewProps> = {}): RoomViewProps & {
  rerenderRoom: (next: Partial<RoomViewProps>) => void;
} {
  const props: RoomViewProps = {
    summary: summary(),
    room: cache(),
    providers: [provider("a")],
    messagesError: null,
    providersError: null,
    roomError: null,
    onLoadOlder: () => Promise.resolve(),
    onSend: () => Promise.resolve(),
    onRetry: () => Promise.resolve(),
    onReload: vi.fn(() => Promise.resolve()),
    calls: fakeRoomCalls(),
    ...change,
  };
  const view = render(<RoomView {...props} />);
  return { ...props, rerenderRoom: (next) => view.rerender(<RoomView {...props} {...next} />) };
}

describe("MembersPanel", () => {
  test("gets the member calls, the defaults, the sessions and the rules", async () => {
    const calls = fakeRoomCalls({
      stopTurn: vi.fn(() => Promise.resolve()),
      compactMember: vi.fn(() => Promise.resolve()),
      listSessions: vi.fn(() => Promise.resolve([])),
      revokeRule: vi.fn(() => Promise.resolve()),
    });
    renderRoom({ calls, agentDefaults: AGENT_DEFAULTS });
    const panel = seen.members;
    await panel?.onStopTurn("impl");
    await panel?.onCompact("impl", "keep the plan");
    await panel?.sessions.listSessions("room-1", "a");
    await panel?.rules.revokeRule("rule-1");
    expect(calls.stopTurn).toHaveBeenCalledWith("impl");
    expect(calls.compactMember).toHaveBeenCalledWith("impl", "keep the plan");
    expect(calls.listSessions).toHaveBeenCalledWith("a");
    expect(calls.revokeRule).toHaveBeenCalledWith("rule-1");
    expect(panel?.defaults).toEqual(AGENT_DEFAULTS);
  });

  test("gets the read of the current settings for the Edit dialog", async () => {
    const settings = {
      role: "r",
      about: "",
      prompt: "p",
      model: null,
      effort: null,
      permissionPreset: "ask" as const,
      contextPolicy: "compact" as const,
      compactThreshold: 75,
    };
    const calls = fakeRoomCalls({ memberSettings: vi.fn(() => Promise.resolve(settings)) });
    renderRoom({ calls });
    await expect(seen.members?.readSettings("impl")).resolves.toEqual(settings);
    expect(calls.memberSettings).toHaveBeenCalledWith("impl");
  });

  test("with no defaults yet, the panel gets undefined", () => {
    renderRoom();
    expect(seen.members?.defaults).toBeUndefined();
    expect(seen.members?.defaultsFailed).toBe(false);
  });

  test("a failed read of the defaults reaches the panel", () => {
    renderRoom({ agentDefaultsFailed: true });
    expect(seen.members?.defaultsFailed).toBe(true);
  });
});

describe("the switch Chat and Agents", () => {
  const button = (name: RegExp) => screen.getByRole("button", { name });
  /** The box of a view: the parent of its double. A box with `hidden` keeps its layout (room.css). */
  const isHidden = (testId: string) =>
    screen.getByTestId(testId).closest(".room-view")?.hasAttribute("hidden");

  test("the room starts with the chat, and reads no agent before the first open", () => {
    renderRoom();
    expect(screen.getByRole("group", { name: "View" })).toBeTruthy();
    expect(button(/^Chat/).getAttribute("aria-pressed")).toBe("true");
    expect(button(/^Agents/).getAttribute("aria-pressed")).toBe("false");
    expect(isHidden("timeline-double")).toBe(false);
    expect(seen.agents).toBeNull();
  });

  test("Agents shows the agents, and the chat keeps its elements", () => {
    const calls = fakeRoomCalls();
    renderRoom({ calls });
    const timeline = screen.getByTestId("timeline-double");
    const composer = screen.getByTestId("composer-double");
    fireEvent.click(button(/^Agents/));
    expect(button(/^Agents/).getAttribute("aria-pressed")).toBe("true");
    expect(isHidden("timeline-double")).toBe(true);
    expect(isHidden("agents-double")).toBe(false);
    expect(seen.agents?.active).toBe(true);
    expect(seen.agents?.selected).toBeNull();
    expect(seen.agents?.focusKey).toBe(0);
    expect(seen.agents?.members.map((item) => item.id)).toEqual(["human", "impl", "rev"]);
    expect(seen.agents?.onStopTurn).toBe(calls.stopTurn);
    const agents = screen.getByTestId("agents-double");
    fireEvent.click(button(/^Chat/));
    expect(isHidden("timeline-double")).toBe(false);
    expect(isHidden("agents-double")).toBe(true);
    expect(seen.agents?.active).toBe(false);
    // The same elements: the scroll position and the draft stay.
    expect(screen.getByTestId("timeline-double")).toBe(timeline);
    expect(screen.getByTestId("composer-double")).toBe(composer);
    expect(screen.getByTestId("agents-double")).toBe(agents);
  });

  test("Transcript of a member card shows Agents with that agent, and asks for the focus", () => {
    renderRoom();
    act(() => seen.members?.onOpenAgent("rev"));
    expect(isHidden("agents-double")).toBe(false);
    expect(seen.agents?.selected).toBe("rev");
    const key = seen.agents?.focusKey;
    expect(key).toBeGreaterThan(0);
    act(() => seen.members?.onOpenAgent("rev"));
    expect(seen.agents?.focusKey).not.toBe(key);
  });

  test("the selected agent stays when the chat shows in between", () => {
    renderRoom();
    fireEvent.click(button(/^Agents/));
    act(() => seen.agents?.onSelect("rev"));
    fireEvent.click(button(/^Chat/));
    fireEvent.click(button(/^Agents/));
    expect(seen.agents?.selected).toBe("rev");
  });

  test("the members panel shows in both views", () => {
    renderRoom();
    fireEvent.click(button(/^Agents/));
    expect(screen.getByRole("complementary", { name: "Members" })).toBeTruthy();
    expect(screen.getByTestId("members-double")).toBeTruthy();
  });

  test("while Agents shows, the button Chat has the count of the messages that wait", () => {
    renderRoom({ summary: summary({ waiting: 2, needsRouting: 1 }) });
    expect(button(/^Chat/).textContent).toBe("Chat");
    fireEvent.click(button(/^Agents/));
    expect(button(/^Chat/).textContent).toContain("3 waiting");
    expect(button(/3 messages wait for a decision/)).toBe(button(/^Chat/));
  });

  test("while Agents shows, the button Chat has the count of the new messages and a close proposal", () => {
    const first = summary({ lastSeq: 3, readSeq: 3 });
    const { rerenderRoom } = renderRoom({ summary: first });
    fireEvent.click(button(/^Agents/));
    expect(button(/^Chat/).textContent).toBe("Chat");
    rerenderRoom({ summary: { ...first, lastSeq: 4, readSeq: 3 } });
    expect(button(/^Chat, 1 new message$/).textContent).toContain(" · 1 new");
    const all = { ...first, lastSeq: 5, readSeq: 3, needsRouting: 1, closeProposal: 5 };
    rerenderRoom({ summary: all });
    expect(button(/^Chat/).textContent).toContain(" · close proposed");
    const name =
      /^Chat, 2 new messages, 1 message waits for a decision, the moderator proposes to close the room$/;
    expect(button(name)).toBe(button(/^Chat/));
    // The human closed the room: nothing waits for an answer.
    rerenderRoom({ summary: { ...all, state: "closed" } });
    expect(button(/^Chat/).textContent).not.toContain("close proposed");
    rerenderRoom({ summary: all });
    fireEvent.click(button(/^Chat/));
    expect(button(/^Chat/).textContent).toBe("Chat");
  });

  test("the app and the timeline get to know if the chat shows", () => {
    const onChatShown = vi.fn();
    const { rerenderRoom } = renderRoom({ onChatShown });
    expect(onChatShown.mock.calls).toEqual([["room-1", true]]);
    expect(seen.timeline?.active).toBe(true);
    fireEvent.click(button(/^Agents/));
    expect(seen.timeline?.active).toBe(false);
    rerenderRoom({ summary: summary({ lastSeq: 9 }) });
    act(() => seen.members?.onOpenAgent("rev"));
    fireEvent.click(button(/^Chat/));
    expect(seen.timeline?.active).toBe(true);
    expect(onChatShown.mock.calls.slice(1)).toEqual([
      ["room-1", false],
      ["room-1", true],
    ]);
  });

  test("Message this agent shows the chat and gives the composer the name, with a new key each time", () => {
    renderRoom();
    fireEvent.click(button(/^Agents/));
    expect(seen.composer?.mention).toBeNull();
    act(() => seen.agents?.onMessage("impl"));
    expect(isHidden("composer-double")).toBe(false);
    const first = seen.composer?.mention;
    expect(first?.name).toBe("impl");
    act(() => seen.agents?.onMessage("impl"));
    expect(seen.composer?.mention?.name).toBe("impl");
    expect(seen.composer?.mention?.key).not.toBe(first?.key);
  });
});
