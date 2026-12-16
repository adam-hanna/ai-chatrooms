// The M2 parts of the timeline (docs/design-m2.md, 11.4 and 11.5): the
// decision line, Needs routing with Route and Dismiss, the room events with
// Continue and the close proposal, and the filters.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { DecisionDraft } from "../../bindings/DecisionDraft";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageView } from "../../bindings/MessageView";
import type { RoomEventKind } from "../../bindings/RoomEventKind";
import type { RoomEventView } from "../../bindings/RoomEventView";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { RoutingDecisionView } from "../../bindings/RoutingDecisionView";
import { CoreError } from "../../core/errors";
import { deferred, HUMAN, member, message, ROOM_ID, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { NOTE_LIMIT } from "./describe";
import {
  CAPPED_TEXT,
  FILTERED_EMPTY_TEXT,
  NEEDS_ROUTING_HUMAN_TEXT,
  NEEDS_ROUTING_MODERATOR_TEXT,
  Timeline,
} from "./Timeline";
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

// The IDs differ from the names, so that a test sees that the timeline shows names.
const LEAD = member("m-lead", { name: "lead", role: "lead", isModerator: true });
const IMPL = member("m-impl", { name: "impl", role: "implementer" });
const REVIEWER = member("m-rev", { name: "reviewer", role: "reviewer" });
const GONE = member("m-gone", { name: "gone", removed: true });
const MEMBERS = byId([HUMAN, LEAD, IMPL, REVIEWER, GONE]);

function byId(list: MemberView[]): Record<string, MemberView> {
  return Object.fromEntries(list.map((item) => [item.id, item]));
}

function decision(change: Partial<RoutingDecisionView> = {}): RoutingDecisionView {
  return {
    decidedBy: LEAD.id,
    action: "route",
    to: [],
    note: null,
    decidedAt: 1,
    noticeSeq: null,
    ...change,
  };
}

function roomEvent(id: number, atSeq: number, kind: RoomEventKind): RoomEventView {
  return { id, roomId: ROOM_ID, atSeq, kind, createdAt: 1 };
}

type Props = {
  messages: MessageView[];
  events?: RoomEventView[];
  room?: RoomSummary;
  members?: Record<string, MemberView>;
  onDecide?: (seq: number, decision: DecisionDraft) => Promise<void>;
  onContinue?: (seq: number) => Promise<void>;
  onAnswerClose?: (accept: boolean) => Promise<void>;
};

function renderTimeline(props: Props) {
  const onDecide = vi.fn(props.onDecide ?? (() => Promise.resolve()));
  const onContinue = vi.fn(props.onContinue ?? (() => Promise.resolve()));
  const onAnswerClose = vi.fn(props.onAnswerClose ?? (() => Promise.resolve()));
  const element = (next: Props) => (
    <Timeline
      messages={next.messages}
      members={next.members ?? MEMBERS}
      events={next.events ?? []}
      room={next.room ?? summary({ hasModerator: true })}
      onDecide={onDecide}
      onContinue={onContinue}
      onAnswerClose={onAnswerClose}
    />
  );
  const view = render(element(props));
  const update = (next: Partial<Props>) => view.rerender(element({ ...props, ...next }));
  return { ...view, update, onDecide, onContinue, onAnswerClose };
}

function row(seq: number): HTMLElement {
  return screen.getByRole("article", { name: new RegExp(`^Message #${seq} from `) });
}

function eventBox(text: RegExp): HTMLElement {
  const boxes = [...document.querySelectorAll<HTMLElement>(".timeline-event")].filter((box) =>
    text.test(box.textContent ?? ""),
  );
  const [box] = boxes;
  if (box === undefined || boxes.length > 1) {
    throw new Error(`not one room event for ${text}`);
  }
  return box;
}

/** The order of the list: `#seq` for a message, `event id` for a room event. */
function order(): string[] {
  return [...document.querySelectorAll<HTMLElement>(".timeline-item")].map((item) =>
    item.dataset.seq !== undefined ? `#${item.dataset.seq}` : `event ${item.dataset.eventId}`,
  );
}

function decisionText(seq: number): string {
  return row(seq).querySelector(".timeline-decision-line")?.textContent ?? "";
}

describe("the decision under a message (PRD 11.2)", () => {
  test("a route by the moderator names the recipients, then the note", () => {
    renderTimeline({
      messages: [
        message(1, {
          from: IMPL.id,
          to: [],
          routingState: "routed",
          decision: decision({ to: [REVIEWER.id], note: "you own correctness" }),
        }),
      ],
    });
    expect(decisionText(1)).toBe("lead routed this to reviewer:");
    expect(
      within(row(1)).getByText("you own correctness").closest(".timeline-decision-note"),
    ).not.toBeNull();
  });

  test("a route by the human to two members, with no note", () => {
    renderTimeline({
      messages: [
        message(1, {
          from: IMPL.id,
          to: [],
          routingState: "routed",
          decision: decision({ decidedBy: HUMAN.id, to: [LEAD.id, REVIEWER.id] }),
        }),
      ],
    });
    expect(decisionText(1)).toBe("You routed this to lead and reviewer.");
    expect(row(1).querySelector(".timeline-decision-note")).toBeNull();
  });

  test("a route to the human says you", () => {
    renderTimeline({
      messages: [
        message(1, {
          from: IMPL.id,
          to: [],
          routingState: "routed",
          decision: decision({ to: [IMPL.id, REVIEWER.id, HUMAN.id] }),
        }),
      ],
    });
    expect(decisionText(1)).toBe("lead routed this to impl, reviewer and you.");
  });

  test("a dismiss shows the reason", () => {
    renderTimeline({
      messages: [
        message(1, {
          from: IMPL.id,
          to: [],
          routingState: "dismissed",
          decision: decision({ action: "dismiss", note: "a duplicate of #4" }),
        }),
      ],
    });
    expect(decisionText(1)).toBe("lead dismissed this:");
    expect(within(row(1)).getByText("a duplicate of #4")).not.toBeNull();
  });

  test("a reply names the reply in the cache and goes to it", () => {
    renderTimeline({
      messages: [
        message(1, {
          from: IMPL.id,
          to: [],
          routingState: "answered",
          decision: decision({ action: "reply" }),
        }),
        message(2, { from: REVIEWER.id, to: [IMPL.id], replyTo: 1 }),
        message(3, { from: LEAD.id, to: [IMPL.id], replyTo: 1 }),
      ],
    });
    expect(decisionText(1)).toBe("lead answered this in #3. Go to #3");
    fireEvent.click(within(row(1)).getByRole("button", { name: "Go to #3" }));
    expect(document.activeElement).toBe(row(3));
  });

  test("a reply that the cache does not have shows no seq", () => {
    renderTimeline({
      messages: [
        message(1, {
          from: IMPL.id,
          to: [],
          routingState: "answered",
          decision: decision({ action: "reply" }),
        }),
      ],
    });
    expect(decisionText(1)).toBe("lead answered this.");
  });

  test("the note and the reason have the Markdown rules of a body (design 8.5)", async () => {
    renderTimeline({
      messages: [
        message(1, {
          from: IMPL.id,
          to: [],
          routingState: "routed",
          decision: decision({ to: [REVIEWER.id], note: "**fix** <img src=x onerror=alert(1)>" }),
        }),
        message(2, {
          from: IMPL.id,
          to: [],
          routingState: "dismissed",
          decision: decision({ action: "dismiss", note: "see [the log](javascript:alert(1))" }),
        }),
      ],
    });
    await settle();
    const note = row(1).querySelector(".timeline-decision-note");
    expect(note?.querySelector("strong")?.textContent).toBe("fix");
    // Raw HTML shows as text, and no image is made.
    expect(note?.textContent).toContain("<img src=x onerror=alert(1)>");
    expect(note?.querySelector("img")).toBeNull();
    // A link shows its address and does not navigate.
    const reason = row(2).querySelector(".timeline-decision-note");
    expect(reason?.textContent).toContain("javascript:alert(1)");
    expect(reason?.querySelector("a[href]")).toBeNull();
  });

  test("a decided message shows no Needs routing", () => {
    renderTimeline({
      messages: [
        message(1, {
          from: IMPL.id,
          to: [],
          routingState: "routed",
          decision: decision({ to: [REVIEWER.id] }),
        }),
      ],
    });
    expect(within(row(1)).queryByText(/^Needs routing/)).toBeNull();
    expect(within(row(1)).queryByRole("button", { name: "Route message #1" })).toBeNull();
  });
});

describe("Needs routing (PRD 11.2, design-m2 5.4)", () => {
  const needsRouting = message(1, { from: IMPL.id, to: [], routingState: "needs_routing" });
  const needsHuman = message(1, { from: IMPL.id, to: [], routingState: "needs_human" });

  test("needs_routing says that the moderator has it, and the human can decide", () => {
    renderTimeline({ messages: [needsRouting] });
    expect(within(row(1)).getByText(NEEDS_ROUTING_MODERATOR_TEXT)).not.toBeNull();
    expect(within(row(1)).getByRole("button", { name: "Route message #1" })).not.toBeNull();
    expect(within(row(1)).getByRole("button", { name: "Dismiss message #1" })).not.toBeNull();
  });

  test("needs_human says that no moderator decides it, and the human can decide", () => {
    renderTimeline({ messages: [needsHuman], room: summary() });
    expect(within(row(1)).getByText(NEEDS_ROUTING_HUMAN_TEXT)).not.toBeNull();
    expect(within(row(1)).getByRole("button", { name: "Route message #1" })).not.toBeNull();
  });

  test("a closed room shows the notice with no controls", () => {
    renderTimeline({ messages: [needsHuman], room: summary({ state: "closed" }) });
    expect(within(row(1)).getByText(NEEDS_ROUTING_HUMAN_TEXT)).not.toBeNull();
    expect(within(row(1)).queryByRole("button", { name: "Route message #1" })).toBeNull();
  });

  test("Route lists each active agent but the sender, and sends a DecisionDraft", async () => {
    const { onDecide } = renderTimeline({ messages: [needsHuman] });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Route message #1" }));
    const form = within(row(1)).getByRole("form", { name: "Route message #1" });
    const boxes = within(form).getAllByRole("checkbox");
    expect(boxes.map((box) => box.closest("label")?.textContent)).toEqual(["lead", "reviewer"]);
    const submit = within(form).getByRole("button", { name: "Route" });
    expect(submit).toHaveProperty("disabled", true);
    fireEvent.click(within(form).getByRole("checkbox", { name: "reviewer" }));
    fireEvent.change(within(form).getByLabelText("Note (optional)"), {
      target: { value: "you own correctness" },
    });
    await settle(() => fireEvent.click(submit));
    expect(onDecide).toHaveBeenCalledWith(1, {
      action: "redirect",
      to: ["reviewer"],
      reason: "you own correctness",
    });
    expect(within(row(1)).queryByRole("form")).toBeNull();
    // The focused control went away: the focus is on the message.
    expect(document.activeElement).toBe(row(1));
  });

  test("the buttons of each message name its number", () => {
    renderTimeline({
      messages: [needsHuman, { ...needsHuman, seq: 2 }],
    });
    expect(within(row(2)).getByRole("button", { name: "Route message #2" })).not.toBeNull();
    expect(within(row(2)).getByRole("button", { name: "Dismiss message #2" })).not.toBeNull();
    expect(within(row(2)).getByRole("button", { name: "Route message #2" }).textContent).toBe(
      "Route…",
    );
  });

  test("a note of only spaces is no note", async () => {
    const { onDecide } = renderTimeline({ messages: [needsHuman] });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Route message #1" }));
    const form = within(row(1)).getByRole("form");
    fireEvent.click(within(form).getByRole("checkbox", { name: "lead" }));
    fireEvent.change(within(form).getByLabelText("Note (optional)"), { target: { value: "  " } });
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Route" })));
    expect(onDecide).toHaveBeenCalledWith(1, { action: "redirect", to: ["lead"], reason: null });
  });

  test("a note over the limit blocks Route and says so", () => {
    renderTimeline({ messages: [needsHuman] });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Route message #1" }));
    const form = within(row(1)).getByRole("form");
    fireEvent.click(within(form).getByRole("checkbox", { name: "lead" }));
    // Each emoji is one character for the hub (a Unicode scalar value).
    fireEvent.change(within(form).getByLabelText("Note (optional)"), {
      target: { value: "😀".repeat(NOTE_LIMIT) },
    });
    expect(within(form).getByRole("button", { name: "Route" })).toHaveProperty("disabled", false);
    fireEvent.change(within(form).getByLabelText("Note (optional)"), {
      target: { value: "😀".repeat(NOTE_LIMIT + 1) },
    });
    expect(within(form).getByRole("button", { name: "Route" })).toHaveProperty("disabled", true);
    expect(within(form).getByText(/too long/)).not.toBeNull();
  });

  test("Dismiss needs a reason and sends a DecisionDraft", async () => {
    const { onDecide } = renderTimeline({ messages: [needsRouting] });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Dismiss message #1" }));
    const form = within(row(1)).getByRole("form", { name: "Dismiss message #1" });
    const submit = within(form).getByRole("button", { name: "Dismiss" });
    expect(submit).toHaveProperty("disabled", true);
    fireEvent.change(within(form).getByLabelText("Reason"), { target: { value: "   " } });
    expect(submit).toHaveProperty("disabled", true);
    fireEvent.change(within(form).getByLabelText("Reason"), { target: { value: "done already" } });
    await settle(() => fireEvent.click(submit));
    expect(onDecide).toHaveBeenCalledWith(1, { action: "refuse", reason: "done already" });
  });

  test("an error shows near the control, and the form keeps its values", async () => {
    const { onDecide } = renderTimeline({
      messages: [needsHuman],
      onDecide: () => Promise.reject(new CoreError("invalid", "already decided by lead")),
    });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Dismiss message #1" }));
    const form = within(row(1)).getByRole("form");
    fireEvent.change(within(form).getByLabelText("Reason"), { target: { value: "no need" } });
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Dismiss" })));
    expect(onDecide).toHaveBeenCalledTimes(1);
    const alert = within(row(1)).getByRole("alert");
    expect(alert.textContent).toBe("already decided by lead");
    expect(within(form).getByLabelText("Reason")).toHaveProperty("value", "no need");
  });

  test("while the call runs, the controls are disabled", async () => {
    const answer = deferred<void>();
    renderTimeline({ messages: [needsHuman], onDecide: () => answer.promise });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Dismiss message #1" }));
    const form = within(row(1)).getByRole("form");
    fireEvent.change(within(form).getByLabelText("Reason"), { target: { value: "no need" } });
    fireEvent.click(within(form).getByRole("button", { name: "Dismiss" }));
    expect(within(form).getByRole("button", { name: "Dismiss" })).toHaveProperty("disabled", true);
    expect(within(row(1)).getByRole("button", { name: "Route message #1" })).toHaveProperty(
      "disabled",
      true,
    );
    await settle(() => answer.resolve());
  });

  test("the decision from the core replaces the controls", () => {
    const { update } = renderTimeline({ messages: [needsHuman] });
    update({
      messages: [
        {
          ...needsHuman,
          routingState: "routed",
          decision: decision({ decidedBy: HUMAN.id, to: [REVIEWER.id] }),
        },
      ],
    });
    expect(within(row(1)).queryByText(NEEDS_ROUTING_HUMAN_TEXT)).toBeNull();
    expect(decisionText(1)).toBe("You routed this to reviewer.");
  });
});

describe("room events (PRD 11.2, design-m2 3.4)", () => {
  const CASES: [RoomEventKind, string][] = [
    [
      { type: "member_joined", member: REVIEWER.id, catchUp: "none", adopted: false },
      "reviewer joined the room.",
    ],
    [
      { type: "member_joined", member: REVIEWER.id, catchUp: "last_messages", adopted: false },
      "reviewer joined the room. It gets the last messages of the room with its first turn.",
    ],
    [
      { type: "member_joined", member: REVIEWER.id, catchUp: "moderator_summary", adopted: false },
      "reviewer joined the room. The moderator writes a summary for it.",
    ],
    [{ type: "member_left", member: GONE.id }, "gone left the room."],
    [{ type: "paused", reason: "human" }, "You paused the room."],
    [{ type: "paused", reason: "turn_budget" }, "The room paused: the turn budget is used."],
    [{ type: "resumed" }, "You resumed the room."],
    [{ type: "closed" }, "The room is closed."],
    [{ type: "reopened" }, "You reopened the room."],
    [
      { type: "depth_capped", seq: 1, depth: 13, cap: 12 },
      "Message #1 was held: its depth 13 is over the depth cap of 12. No agent got it.",
    ],
    [{ type: "continued", seq: 1 }, "You continued message #1. It was delivered at depth 0."],
    [
      { type: "turn_limit_hit", member: IMPL.id, limit: 30, until: 1 },
      "impl used 30 turns in an hour. Its deliveries wait until ",
    ],
    [{ type: "routing_escalated", seq: 1 }, "Nobody routed message #1 in time. It needs you now."],
    [{ type: "close_proposed", seq: 1, by: LEAD.id }, "lead proposes to close the room (#1)."],
    [{ type: "close_declined", seq: 1 }, "You kept the room open (#1)."],
    [{ type: "settings_changed" }, "The room settings changed."],
    [
      { type: "brief_changed" },
      "The brief changed. Agents get the new brief with their next turn.",
    ],
  ];

  test.each(CASES)("%o says its text", (kind, text) => {
    renderTimeline({ messages: [message(1, { from: IMPL.id })], events: [roomEvent(1, 1, kind)] });
    const line = document.querySelector(".timeline-event-line")?.textContent ?? "";
    expect(line.startsWith(text)).toBe(true);
  });

  test("an event shows after the message of its atSeq, in id order", () => {
    renderTimeline({
      messages: [1, 2, 3].map((seq) => message(seq, { from: IMPL.id })),
      events: [
        roomEvent(1, 0, { type: "settings_changed" }),
        roomEvent(2, 2, { type: "brief_changed" }),
        roomEvent(3, 2, { type: "resumed" }),
        roomEvent(4, 3, { type: "closed" }),
      ],
    });
    expect(order()).toEqual(["event 1", "#1", "#2", "event 2", "event 3", "#3", "event 4"]);
  });

  test("an event of an older page that is not loaded does not show", () => {
    renderTimeline({
      messages: [5, 6].map((seq) => message(seq, { from: IMPL.id })),
      events: [roomEvent(1, 2, { type: "resumed" }), roomEvent(2, 4, { type: "closed" })],
    });
    expect(order()).toEqual(["event 2", "#5", "#6"]);
  });

  test("with no message, the events show", () => {
    renderTimeline({ messages: [], events: [roomEvent(1, 0, { type: "resumed" })] });
    expect(order()).toEqual(["event 1"]);
  });

  test("a member name in an event is isolated", () => {
    renderTimeline({
      messages: [],
      events: [roomEvent(1, 0, { type: "member_left", member: IMPL.id })],
    });
    expect(eventBox(/impl left/).querySelector("bdi")?.textContent).toBe("impl");
  });
});

describe("room events and the scroll rules (design 8.4)", () => {
  const list = Array.from({ length: 10 }, (_, index) =>
    message(index + 1, { from: IMPL.id, to: [HUMAN.id] }),
  );

  test("at the end, a new room event keeps the view at the end", () => {
    const { update } = renderTimeline({ messages: list });
    expect(layout.top()).toBe(layout.maxTop());
    const before = layout.maxTop();
    update({ events: [roomEvent(1, 10, { type: "resumed" })] });
    expect(layout.maxTop()).toBeGreaterThan(before);
    expect(layout.top()).toBe(layout.maxTop());
  });

  test("scrolled up, a new room event above keeps the view in place", () => {
    const { update } = renderTimeline({ messages: list });
    layout.scrollTo(250);
    const before = layout.offsetOf(4);
    update({ events: [roomEvent(1, 1, { type: "resumed" })] });
    expect(order().slice(0, 3)).toEqual(["#1", "event 1", "#2"]);
    expect(layout.offsetOf(4)).toBe(before);
    expect(layout.top()).toBe(350);
  });

  test("an event before the window of 200 messages does not show at its top", () => {
    const many = Array.from({ length: 250 }, (_, index) =>
      message(index + 1, { from: IMPL.id, to: [HUMAN.id] }),
    );
    renderTimeline({
      messages: many,
      events: [
        roomEvent(1, 10, { type: "resumed" }),
        roomEvent(2, 50, { type: "brief_changed" }),
        roomEvent(3, 60, { type: "settings_changed" }),
      ],
    });
    const shown = order();
    expect(shown.slice(0, 2)).toEqual(["event 2", "#51"]);
    expect(shown.slice(shown.indexOf("#60"), shown.indexOf("#60") + 2)).toEqual(["#60", "event 3"]);
    expect(shown).not.toContain("event 1");
  });
});

describe("Continue on a depth-cap event (design-m2 5.5)", () => {
  const capped = message(1, { from: IMPL.id, routingState: "capped", depth: 13 });
  const event = roomEvent(1, 1, { type: "depth_capped", seq: 1, depth: 13, cap: 12 });

  test("while the message is capped, Continue calls onContinue with its seq", async () => {
    const { onContinue } = renderTimeline({ messages: [capped], events: [event] });
    expect(within(row(1)).getByText(CAPPED_TEXT)).not.toBeNull();
    await settle(() =>
      fireEvent.click(
        within(eventBox(/was held/)).getByRole("button", { name: "Continue message #1" }),
      ),
    );
    expect(onContinue).toHaveBeenCalledWith(1);
    expect(document.activeElement).toBe(eventBox(/was held/));
  });

  test("a closed room shows no Continue", () => {
    renderTimeline({ messages: [capped], events: [event], room: summary({ state: "closed" }) });
    expect(screen.queryByRole("button", { name: "Continue message #1" })).toBeNull();
  });

  test("after the Continue, the button goes away", () => {
    const { update } = renderTimeline({ messages: [capped], events: [event] });
    update({
      messages: [{ ...capped, routingState: "addressed", depth: 0 }],
      events: [event, roomEvent(2, 1, { type: "continued", seq: 1 })],
    });
    expect(screen.queryByRole("button", { name: "Continue message #1" })).toBeNull();
    expect(screen.queryByText(CAPPED_TEXT)).toBeNull();
  });

  test("a message that is not in the cache shows no Continue", () => {
    renderTimeline({ messages: [message(2, { from: IMPL.id })], events: [event] });
    expect(screen.queryByRole("button", { name: "Continue message #1" })).toBeNull();
  });

  test("an error shows near the button, which stays", async () => {
    renderTimeline({
      messages: [capped],
      events: [event],
      onContinue: () => Promise.reject(new CoreError("invalid", "the message is not capped")),
    });
    const box = eventBox(/was held/);
    await settle(() =>
      fireEvent.click(within(box).getByRole("button", { name: "Continue message #1" })),
    );
    expect(within(box).getByRole("alert").textContent).toBe("the message is not capped");
    expect(within(box).getByRole("button", { name: "Continue message #1" })).toHaveProperty(
      "disabled",
      false,
    );
  });

  test("while the call runs, Continue is disabled", async () => {
    const answer = deferred<void>();
    renderTimeline({ messages: [capped], events: [event], onContinue: () => answer.promise });
    const button = within(eventBox(/was held/)).getByRole("button", {
      name: "Continue message #1",
    });
    fireEvent.click(button);
    expect(button).toHaveProperty("disabled", true);
    await settle(() => answer.resolve());
  });
});

describe("the close proposal (design-m2 5.8)", () => {
  const proposal = message(4, {
    from: LEAD.id,
    to: [HUMAN.id],
    kind: "result",
    body: "All done.",
  });
  const event = roomEvent(1, 4, { type: "close_proposed", seq: 4, by: LEAD.id });

  test("while the proposal is open, Accept and Keep open answer it", async () => {
    const { onAnswerClose } = renderTimeline({
      messages: [proposal],
      events: [event],
      room: summary({ hasModerator: true, closeProposal: 4 }),
    });
    const box = eventBox(/proposes to close/);
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Accept" })));
    expect(onAnswerClose).toHaveBeenLastCalledWith(true);
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Keep open" })));
    expect(onAnswerClose).toHaveBeenLastCalledWith(false);
    expect(document.activeElement).toBe(box);
  });

  test("at the end, the controls of a proposal that opens keep the view at the end", () => {
    // propose_close emits the event, then the room with the proposal: the
    // controls add height after the event shows.
    const { update } = renderTimeline({
      messages: [1, 2, 3, 4].map((seq) => (seq === 4 ? proposal : message(seq, { from: IMPL.id }))),
      events: [event],
      room: summary({ closeProposal: null }),
    });
    expect(layout.top()).toBe(layout.maxTop());
    layout.setRowHeight((seq) => (Number.isNaN(seq) ? 160 : 100));
    update({ room: summary({ closeProposal: 4 }) });
    expect(layout.top()).toBe(layout.maxTop());
  });

  test("with no open proposal, or another one, there are no controls", () => {
    const { update } = renderTimeline({
      messages: [proposal],
      events: [event],
      room: summary({ closeProposal: null }),
    });
    expect(screen.queryByRole("button", { name: "Accept" })).toBeNull();
    update({ room: summary({ closeProposal: 9 }) });
    expect(screen.queryByRole("button", { name: "Accept" })).toBeNull();
  });

  test("a closed room shows no controls", () => {
    renderTimeline({
      messages: [proposal],
      events: [event],
      room: summary({ state: "closed", closeProposal: 4 }),
    });
    expect(screen.queryByRole("button", { name: "Keep open" })).toBeNull();
  });

  test("an error shows near the controls", async () => {
    renderTimeline({
      messages: [proposal],
      events: [event],
      room: summary({ closeProposal: 4 }),
      onAnswerClose: () => Promise.reject(new CoreError("invalid", "no open proposal")),
    });
    const box = eventBox(/proposes to close/);
    await settle(() => fireEvent.click(within(box).getByRole("button", { name: "Keep open" })));
    expect(within(box).getByRole("alert").textContent).toBe("no open proposal");
  });
});

describe("filters (PRD 11.2)", () => {
  const messages = [
    message(1, { from: HUMAN.id, to: [IMPL.id], kind: "task" }),
    message(2, { from: IMPL.id, to: [REVIEWER.id], kind: "question" }),
    message(3, { from: REVIEWER.id, to: [HUMAN.id], kind: "result" }),
    message(4, {
      from: IMPL.id,
      to: [],
      routingState: "routed",
      decision: decision({ to: [REVIEWER.id] }),
    }),
  ];
  const events = [
    roomEvent(1, 1, {
      type: "member_joined",
      member: REVIEWER.id,
      catchUp: "none",
      adopted: false,
    }),
    roomEvent(2, 2, { type: "settings_changed" }),
  ];

  function choose(label: string, value: string): void {
    fireEvent.change(screen.getByLabelText(label), { target: { value } });
  }

  test("the member filter shows what the member sent, got or was routed, and its events", () => {
    renderTimeline({ messages, events });
    choose("Member", REVIEWER.id);
    // Message 1 does not show, so the event after it goes to the top.
    expect(order()).toEqual(["event 1", "#2", "#3", "#4"]);
    choose("Member", IMPL.id);
    expect(order()).toEqual(["#1", "#2", "#4"]);
    choose("Member", "");
    expect(order()).toEqual(["#1", "event 1", "#2", "event 2", "#3", "#4"]);
  });

  test("a filter does not hide the controls of a message that shows", () => {
    const capped = message(1, { from: IMPL.id, routingState: "capped", depth: 13 });
    const pending = message(2, { from: IMPL.id, to: [], routingState: "needs_routing" });
    const proposal = message(3, { from: LEAD.id, to: [HUMAN.id], kind: "result" });
    renderTimeline({
      messages: [capped, pending, proposal],
      events: [
        roomEvent(1, 1, { type: "depth_capped", seq: 1, depth: 13, cap: 12 }),
        roomEvent(2, 3, { type: "close_proposed", seq: 3, by: LEAD.id }),
      ],
      room: summary({ hasModerator: true, closeProposal: 3 }),
    });
    // The depth-cap event names no member: it shows with its message.
    choose("Member", IMPL.id);
    expect(screen.getByRole("button", { name: "Continue message #1" })).not.toBeNull();
    // The moderator has the delivery of an undecided message.
    choose("Member", LEAD.id);
    expect(order()).toEqual(["#2", "#3", "event 2"]);
    expect(screen.getByRole("button", { name: "Route message #2" })).not.toBeNull();
    // The kind filter shows the proposal and its event.
    choose("Member", "");
    choose("Kind", "result");
    expect(order()).toEqual(["#3", "event 2"]);
    expect(screen.getByRole("button", { name: "Keep open" })).not.toBeNull();
  });

  test("the kind filter shows one kind, and Room events shows only the events", () => {
    renderTimeline({ messages, events });
    choose("Kind", "question");
    expect(order()).toEqual(["#2"]);
    choose("Kind", "events");
    expect(order()).toEqual(["event 1", "event 2"]);
    fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(order()).toEqual(["#1", "event 1", "#2", "event 2", "#3", "#4"]);
    expect(screen.queryByRole("button", { name: "Clear filters" })).toBeNull();
  });

  test("the two filters apply together, and no match says so", () => {
    renderTimeline({ messages, events });
    choose("Member", HUMAN.id);
    choose("Kind", "question");
    expect(order()).toEqual([]);
    expect(screen.getByText(FILTERED_EMPTY_TEXT)).not.toBeNull();
  });

  test("the member list has each member, also a removed one", () => {
    renderTimeline({ messages, events });
    const select = screen.getByLabelText("Member");
    expect([...select.querySelectorAll("option")].map((option) => option.textContent)).toEqual([
      "All members",
      "You",
      "lead",
      "impl",
      "reviewer",
      "gone (removed)",
    ]);
  });

  test("at the end, a filter keeps the view at the end, and a new message follows", () => {
    const list = Array.from({ length: 10 }, (_, index) =>
      message(index + 1, { from: index % 2 === 0 ? IMPL.id : REVIEWER.id, to: [HUMAN.id] }),
    );
    const { update } = renderTimeline({ messages: list });
    choose("Member", IMPL.id);
    expect(layout.top()).toBe(layout.maxTop());
    update({ messages: [...list, message(11, { from: IMPL.id, to: [HUMAN.id] })] });
    expect(layout.top()).toBe(layout.maxTop());
    expect(order().at(-1)).toBe("#11");
  });

  test("scrolled up, a filter keeps the message at the top of the view when it still shows", () => {
    const list = Array.from({ length: 10 }, (_, index) =>
      message(index + 1, { from: index % 2 === 0 ? IMPL.id : REVIEWER.id, to: [HUMAN.id] }),
    );
    renderTimeline({ messages: list });
    // Message 5 (from impl) is at the top of the view.
    layout.scrollTo(400);
    expect(layout.offsetOf(5)).toBe(0);
    choose("Member", IMPL.id);
    expect(order()).toEqual(["#1", "#3", "#5", "#7", "#9"]);
    expect(layout.offsetOf(5)).toBe(0);
  });

  test("scrolled up, a filter that hides the message of the view goes to the end", () => {
    const list = Array.from({ length: 10 }, (_, index) =>
      message(index + 1, { from: index % 2 === 0 ? IMPL.id : REVIEWER.id, to: [HUMAN.id] }),
    );
    renderTimeline({ messages: list });
    // Message 4 (from reviewer) is at the top of the view.
    layout.scrollTo(300);
    choose("Member", IMPL.id);
    expect(layout.top()).toBe(layout.maxTop());
  });

  test("a reply link to a message that the filters hide clears them and goes to it", () => {
    renderTimeline({
      messages: [
        message(1, { from: REVIEWER.id, to: [IMPL.id], kind: "task" }),
        message(2, { from: IMPL.id, to: [REVIEWER.id], replyTo: 1 }),
      ],
    });
    choose("Kind", "message");
    expect(order()).toEqual(["#2"]);
    fireEvent.click(within(row(2)).getByRole("button", { name: "In reply to #1" }));
    expect(order()).toEqual(["#1", "#2"]);
    expect(screen.getByLabelText("Kind")).toHaveProperty("value", "");
    expect(document.activeElement).toBe(row(1));
  });
});
