// The M4 room event of the timeline: `RouteChanged` (docs/design-m4.md,
// section 6.3). The line stays in the timeline: a notice that comes while
// the window has the focus is dropped (section 10).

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

const IMPL = member("m-impl", { name: "impl" });
const REV = member("m-rev", { name: "reviewer" });
const MEMBERS: Record<string, MemberView> = Object.fromEntries(
  [HUMAN, IMPL, REV].map((item) => [item.id, item]),
);

function roomEvent(id: number, kind: RoomEventKind): RoomEventView {
  return { id, roomId: ROOM_ID, atSeq: 1, kind, createdAt: 1 };
}

const resolved = () => Promise.resolve();

function lines(events: RoomEventView[]): string[] {
  render(
    <Timeline
      messages={[message(1, { from: IMPL.id })]}
      members={MEMBERS}
      events={events}
      room={summary()}
      onDecide={resolved}
      onContinue={resolved}
      onAnswerClose={resolved}
    />,
  );
  return [...document.querySelectorAll(".timeline-event-line")].map((line) =>
    (line.textContent ?? "")
      .replace(/\s*\d{1,2}:\d{2}$/, "")
      .replace(/\s+[A-Z][a-z]{2} \d+, .*$/, ""),
  );
}

const TO_KEY: RoomEventKind = { type: "route_changed", member: IMPL.id, route: "api_key" };
const BACK: RoomEventKind = { type: "route_changed", member: REV.id, route: "subscription" };

describe("the RouteChanged line", () => {
  test("a move to the API key", () => {
    expect(lines([roomEvent(1, TO_KEY)])).toEqual(["impl now uses your API key."]);
  });

  test("a move back to the subscription", () => {
    expect(lines([roomEvent(1, BACK)])).toEqual(["reviewer uses your subscription again."]);
  });

  test("the member filter finds it", () => {
    expect(eventMembers(TO_KEY)).toEqual([IMPL.id]);
    expect(eventMatches(roomEvent(1, TO_KEY), { member: IMPL.id, kind: null })).toBe(true);
    expect(eventMatches(roomEvent(1, TO_KEY), { member: REV.id, kind: null })).toBe(false);
  });
});

describe("the trust notice of the migration (issue #370)", () => {
  test("one line that names the switch, and no member", () => {
    const kind: RoomEventKind = { type: "repo_trust_notice" };
    expect(lines([roomEvent(1, kind)])).toEqual([
      "This version asks you to trust the settings of each repository. The settings of this room's repository are not trusted, so from its next start each agent starts without the settings files and instruction files of the repository. Room settings has the switch.",
    ]);
    expect(eventMembers(kind)).toEqual([]);
  });
});
