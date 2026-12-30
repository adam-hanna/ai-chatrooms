// The M3 room events of the timeline (docs/design-m3.md, sections 3.4, 8.3,
// 8.4 and 13.4): the compactions, the restarts, the edits, an adopted
// session, and the Full auto notice.

import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomEventKind } from "../../bindings/RoomEventKind";
import type { RoomEventView } from "../../bindings/RoomEventView";
import { HUMAN, member, message, ROOM_ID, summary } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { eventMatches, eventMembers } from "./describe";
import { Timeline } from "./Timeline";
import { type FakeLayout, installFakeLayout } from "./testLayout";

failOnConsoleErrors();

let layout: FakeLayout;

beforeEach(() => {
  layout = installFakeLayout();
});

afterEach(() => {
  cleanup();
  layout.restore();
});

const LEAD = member("m-lead", { name: "lead", isModerator: true });
const IMPL = member("m-impl", { name: "impl" });
const REV = member("m-rev", { name: "reviewer" });
const MEMBERS: Record<string, MemberView> = Object.fromEntries(
  [HUMAN, LEAD, IMPL, REV].map((item) => [item.id, item]),
);

function roomEvent(id: number, kind: RoomEventKind): RoomEventView {
  return { id, roomId: ROOM_ID, atSeq: 1, kind, createdAt: 1 };
}

const resolved = () => Promise.resolve();

function element(events: RoomEventView[]) {
  return (
    <Timeline
      messages={[message(1, { from: IMPL.id })]}
      members={MEMBERS}
      events={events}
      room={summary()}
      onDecide={resolved}
      onContinue={resolved}
      onAnswerClose={resolved}
    />
  );
}

function lines(): string[] {
  return [...document.querySelectorAll(".timeline-event-line")].map((line) =>
    // The time of the event follows the text.
    (line.textContent ?? "")
      .replace(/\s*\d{1,2}:\d{2}$/, "")
      .replace(/\s+[A-Z][a-z]{2} \d+, .*$/, ""),
  );
}

const CASES: [RoomEventKind, string][] = [
  [
    { type: "member_joined", member: IMPL.id, catchUp: "none", adopted: true },
    "impl joined the room with its own session.",
  ],
  [
    { type: "member_joined", member: IMPL.id, catchUp: "last_messages", adopted: true },
    "impl joined the room with its own session. It gets the last messages of the room with its first turn.",
  ],
  [
    {
      type: "compacted",
      member: IMPL.id,
      cause: "requested",
      trigger: "threshold",
      beforeTokens: 182_000,
      afterTokens: 41_000,
    },
    "impl was compacted: 182k → 41k tokens (the threshold).",
  ],
  [
    {
      type: "compacted",
      member: IMPL.id,
      cause: "requested",
      trigger: "human",
      beforeTokens: 182_000,
      afterTokens: null,
    },
    "impl was compacted at 182k tokens (you asked).",
  ],
  [
    {
      type: "compacted",
      member: LEAD.id,
      cause: "requested",
      trigger: "moderator",
      beforeTokens: null,
      afterTokens: null,
    },
    "lead was compacted (the moderator asked).",
  ],
  [
    {
      type: "compacted",
      member: IMPL.id,
      cause: "provider",
      trigger: null,
      beforeTokens: null,
      afterTokens: 30_000,
    },
    "impl was compacted: now 30k tokens (by its CLI).",
  ],
  [
    { type: "compaction_failed", member: IMPL.id, trigger: "human" },
    "impl: the compaction failed (you asked). Its context stays as it was.",
  ],
  [
    { type: "restarted", member: LEAD.id, reason: "handoff", trigger: "threshold" },
    "lead restarted with a handoff note (the threshold).",
  ],
  [
    { type: "restarted", member: IMPL.id, reason: "start_fresh", trigger: null },
    "impl started fresh: a new session with the last messages of the room.",
  ],
  [
    { type: "restart_failed", member: LEAD.id },
    "lead: the restart with a handoff note failed. Its session stays.",
  ],
  [{ type: "member_edited", member: IMPL.id }, "impl was edited."],
  [
    { type: "full_auto_notice", members: [IMPL.id, REV.id] },
    "These agents run on Full auto because an earlier version had no other preset: impl and reviewer. Use Edit to change it.",
  ],
  // #500: the room switch "Full auto for every agent".
  [
    { type: "full_auto_switched", on: true, members: [IMPL.id] },
    "You turned on Full auto for every agent: impl. Each runs on Full auto from its next turn, also an agent that you add. The moderator stays on Ask.",
  ],
  [
    { type: "full_auto_switched", on: false, members: [IMPL.id] },
    "You turned off Full auto for every agent: impl. Each runs on its own preset again from its next turn.",
  ],
];

describe("the texts of the M3 room events", () => {
  test.each(CASES)("%o", (kind, text) => {
    render(element([roomEvent(1, kind)]));
    expect(lines()).toEqual([text]);
  });

  test("the measure of a compaction replaces the line of the same event", () => {
    const before: RoomEventKind = {
      type: "compacted",
      member: IMPL.id,
      cause: "requested",
      trigger: "threshold",
      beforeTokens: 182_000,
      afterTokens: null,
    };
    const view = render(element([roomEvent(7, before)]));
    expect(lines()).toEqual(["impl was compacted at 182k tokens (the threshold)."]);
    view.rerender(element([roomEvent(7, { ...before, afterTokens: 41_000 })]));
    expect(lines()).toEqual(["impl was compacted: 182k → 41k tokens (the threshold)."]);
  });

  test("the Full auto notice has the warning style", () => {
    render(element([roomEvent(1, { type: "full_auto_notice", members: [IMPL.id] })]));
    expect(document.querySelector(".timeline-event-full_auto_notice")).not.toBeNull();
  });

  test("#500: a switch of a room with no agent says so with no names", () => {
    render(element([roomEvent(1, { type: "full_auto_switched", on: true, members: [] })]));
    expect(lines()).toEqual([
      "You turned on Full auto for every agent. Each agent that you add runs on Full auto. The moderator stays on Ask.",
    ]);
    expect(document.querySelector(".timeline-event-full_auto_switched")).not.toBeNull();
  });
});

describe("the member filter", () => {
  test("each new event names its member", () => {
    for (const [kind] of CASES) {
      const named = eventMembers(kind);
      if (kind.type === "full_auto_notice") {
        expect(named).toEqual([IMPL.id, REV.id]);
      } else {
        expect(named).toHaveLength(1);
        expect(eventMatches(roomEvent(1, kind), { member: named[0] ?? null, kind: null })).toBe(
          true,
        );
      }
    }
  });
});
