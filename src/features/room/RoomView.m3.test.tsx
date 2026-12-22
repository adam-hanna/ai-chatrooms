// The M3 props of RoomView (docs/design-m3.md, sections 13.3 to 13.5): the
// member calls of MembersPanel, the transcript drawer and "Message this
// agent". This test checks the props that RoomView gives, not the output of
// the parts.

import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { CoreError } from "../../core/errors";
import { AGENT_DEFAULTS } from "../../state/fakeCore";
import type { RoomCache } from "../../state/reducer";
import { HUMAN, member, messages, provider, summary, turns } from "../../state/testing";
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
vi.mock("../transcript/TranscriptDrawer", async () => ({
  TranscriptDrawer: (await import("./testDoubles")).TranscriptDrawerDouble,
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

function renderRoom(change: Partial<RoomViewProps> = {}): RoomViewProps {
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
  render(<RoomView {...props} />);
  return props;
}

describe("MembersPanel", () => {
  test("gets the member calls, the defaults, the sessions and the rules", async () => {
    const calls = fakeRoomCalls({
      stopTurn: vi.fn(() => Promise.resolve()),
      compactMember: vi.fn(() => Promise.resolve()),
      openTranscript: vi.fn(),
      listSessions: vi.fn(() => Promise.resolve([])),
      revokeRule: vi.fn(() => Promise.resolve()),
    });
    renderRoom({ calls, agentDefaults: AGENT_DEFAULTS });
    const panel = seen.members;
    await panel?.onStopTurn("impl");
    await panel?.onCompact("impl", "keep the plan");
    panel?.onOpenTranscript("impl");
    await panel?.sessions.listSessions("room-1", "a");
    await panel?.rules.revokeRule("rule-1");
    expect(calls.stopTurn).toHaveBeenCalledWith("impl");
    expect(calls.compactMember).toHaveBeenCalledWith("impl", "keep the plan");
    expect(calls.openTranscript).toHaveBeenCalledWith("impl");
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

describe("the transcript drawer", () => {
  test("shows no drawer when the transcript is closed", () => {
    renderRoom();
    expect(seen.transcript).toBeNull();
  });

  test("shows the drawer of a member of the room with its turns and its activity", () => {
    const calls = fakeRoomCalls({ closeTranscript: vi.fn(), loadOlderTurns: vi.fn() });
    renderRoom({ calls, transcript: { memberId: "impl", turns: turns(1, 2), fromStart: true } });
    expect(seen.transcript?.member.id).toBe("impl");
    expect(seen.transcript?.turns.map((item) => item.id)).toEqual(["t1", "t2"]);
    expect(seen.transcript?.fromStart).toBe(true);
    expect(seen.transcript?.activity?.text).toBe("Working");
    seen.transcript?.onClose();
    void seen.transcript?.onLoadOlder();
    expect(calls.closeTranscript).toHaveBeenCalledTimes(1);
    expect(calls.loadOlderTurns).toHaveBeenCalledTimes(1);
  });

  test("the covered members panel leaves the tab order while the drawer is open", () => {
    renderRoom({ transcript: { memberId: "impl", turns: [], fromStart: true } });
    expect(
      screen.getByRole("complementary", { name: "Members", hidden: true }).hasAttribute("inert"),
    ).toBe(true);
  });

  test("the members panel is active with no drawer", () => {
    renderRoom();
    expect(screen.getByRole("complementary", { name: "Members" }).hasAttribute("inert")).toBe(
      false,
    );
  });

  test("a member that the room does not hold shows no drawer", () => {
    renderRoom({ transcript: { memberId: "gone", turns: [], fromStart: false } });
    expect(seen.transcript).toBeNull();
  });

  test("a read error shows near the drawer with Read again", () => {
    const props = renderRoom({
      transcript: { memberId: "impl", turns: [], fromStart: false },
      transcriptError: new CoreError("internal", "the read failed"),
    });
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toContain("The transcript could not be read: the read failed");
    act(() => alert.querySelector("button")?.click());
    expect(props.onReload).toHaveBeenCalledTimes(1);
  });

  test("Message this agent gives the composer the name, with a new key each time", () => {
    renderRoom({ transcript: { memberId: "impl", turns: [], fromStart: true } });
    expect(seen.composer?.mention).toBeNull();
    act(() => seen.transcript?.onMessage("impl"));
    const first = seen.composer?.mention;
    expect(first?.name).toBe("impl");
    act(() => seen.transcript?.onMessage("impl"));
    expect(seen.composer?.mention?.name).toBe("impl");
    expect(seen.composer?.mention?.key).not.toBe(first?.key);
  });
});
