// The gate in the timeline (docs/design-m5.md, sections 4.2, 5.6, 15.3,
// 15.4 and 17): the line of each message that waits, from the state of the
// moderator and of the room; Deliver, Redirect and Dismiss of the human; the
// lines of a decided message; the decision notice; the room events of M5;
// and the count of the head with its jump.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { type JSX, useState } from "react";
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
import {
  DELIVER_NONE_TEXT,
  MODERATOR_ERROR_TEXT,
  MODERATOR_HELD_TEXT,
  MODERATOR_PAUSED_TEXT,
  MODERATOR_STARTING_TEXT,
  MODERATOR_STOPPED_TEXT,
  NO_MODERATOR_TEXT,
  NOT_DECIDED_TEXT,
  NOTE_LIMIT,
  REASON_HINT,
  WAITING_FOR_MODERATOR_TEXT,
} from "./describe";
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

// The IDs differ from the names, so that a test sees that the timeline shows names.
const MOD = member("m-mod", { name: "mod", role: "moderator", isModerator: true });
const IMPL = member("m-impl", { name: "impl" });
const REVIEWER = member("m-rev", { name: "reviewer", role: "reviewer" });
const GONE = member("m-gone", { name: "gone", removed: true });

function byId(list: MemberView[]): Record<string, MemberView> {
  return Object.fromEntries(list.map((item) => [item.id, item]));
}

const MEMBERS = byId([HUMAN, MOD, IMPL, REVIEWER, GONE]);
const NO_MODERATOR = byId([HUMAN, IMPL, REVIEWER, GONE]);
const MODERATED = summary({ hasModerator: true });

function decision(change: Partial<RoutingDecisionView> = {}): RoutingDecisionView {
  return {
    decidedBy: MOD.id,
    action: "allow",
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
  onLoadOlder?: () => Promise<void>;
  hasOlder?: boolean;
};

function renderTimeline(props: Props) {
  const onDecide = vi.fn(props.onDecide ?? (() => Promise.resolve()));
  const onContinue = vi.fn(props.onContinue ?? (() => Promise.resolve()));
  const element = (next: Props) => (
    <Timeline
      messages={next.messages}
      members={next.members ?? MEMBERS}
      events={next.events ?? []}
      room={next.room ?? MODERATED}
      onDecide={onDecide}
      onContinue={onContinue}
      onAnswerClose={() => Promise.resolve()}
      {...(next.onLoadOlder === undefined ? {} : { onLoadOlder: next.onLoadOlder })}
      {...(next.hasOlder === undefined ? {} : { hasOlder: next.hasOlder })}
    />
  );
  const view = render(element(props));
  const update = (next: Partial<Props>) => view.rerender(element({ ...props, ...next }));
  return { ...view, update, onDecide, onContinue };
}

function row(seq: number): HTMLElement {
  return screen.getByRole("article", { name: new RegExp(`^Message #${seq} from `) });
}

function notice(seq: number): string {
  return row(seq).querySelector(".timeline-needs .timeline-notice")?.textContent ?? "";
}

function decisionText(seq: number): string {
  return row(seq).querySelector(".timeline-decision-line")?.textContent ?? "";
}

/** A message of impl to reviewer at the gate. */
function waits(seq: number, change: Partial<MessageView> = {}): MessageView {
  return message(seq, {
    from: IMPL.id,
    to: [REVIEWER.id],
    routingState: "needs_routing",
    ...change,
  });
}

describe("the line of a message that waits (design-m5 4.2, 15.4, 17)", () => {
  test("needs_routing waits for the moderator; needs_human waits for a decision", () => {
    renderTimeline({
      messages: [waits(1), waits(2, { routingState: "needs_human" })],
    });
    expect(notice(1)).toBe(WAITING_FOR_MODERATOR_TEXT);
    expect(notice(1)).toBe("Waiting for the moderator.");
    expect(notice(2)).toBe(NOT_DECIDED_TEXT);
    expect(notice(2)).toBe("Waiting for a decision: the moderator did not decide it.");
  });

  test("in a room with no moderator, needs_human says so", () => {
    renderTimeline({
      messages: [waits(1, { routingState: "needs_human" })],
      members: NO_MODERATOR,
      room: summary(),
    });
    expect(notice(1)).toBe(NO_MODERATOR_TEXT);
    expect(notice(1)).toBe("Waiting for a decision: the room has no moderator.");
  });

  test.each<[string, Partial<MemberView>, Partial<RoomSummary>, string]>([
    ["starting", { state: "starting" }, {}, "Waiting for the moderator: it is starting."],
    ["error", { state: "error" }, {}, "Waiting for the moderator: it has an error."],
    [
      "held by the room pause",
      { state: "held", hold: { reason: "room_paused", until: null } },
      {},
      "Waiting for the moderator: the room is paused.",
    ],
    ["in a paused room", { state: "idle" }, { state: "paused" }, MODERATOR_PAUSED_TEXT],
    [
      "held with no end time",
      { state: "held", hold: { reason: "rate_limited", until: null } },
      {},
      MODERATOR_HELD_TEXT,
    ],
    ["stopped", { state: "stopped" }, {}, MODERATOR_STOPPED_TEXT],
    ["running", { state: "running" }, {}, WAITING_FOR_MODERATOR_TEXT],
    ["compacting", { state: "compacting" }, {}, WAITING_FOR_MODERATOR_TEXT],
    [
      "stopped in a closed room",
      { state: "stopped" },
      { state: "closed" },
      WAITING_FOR_MODERATOR_TEXT,
    ],
  ])("a moderator that is %s gives its wait text", (_name, change, room, text) => {
    renderTimeline({
      messages: [waits(1)],
      members: { ...MEMBERS, [MOD.id]: { ...MOD, ...change } },
      room: summary({ hasModerator: true, ...room }),
    });
    expect(notice(1)).toBe(text);
  });

  test("the texts of the starting and the error state are those of the design", () => {
    expect(MODERATOR_STARTING_TEXT).toBe("Waiting for the moderator: it is starting.");
    expect(MODERATOR_ERROR_TEXT).toBe("Waiting for the moderator: it has an error.");
  });

  test("a moderator held until a time names the time", () => {
    const until = new Date(2026, 11, 17, 14, 30).getTime();
    renderTimeline({
      messages: [waits(1)],
      members: {
        ...MEMBERS,
        [MOD.id]: { ...MOD, state: "held", hold: { reason: "turn_limit", until } },
      },
    });
    const time = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
    const date = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
    const today = new Date().toDateString() === new Date(until).toDateString();
    expect(notice(1)).toBe(
      `Waiting for the moderator: it is held until ${(today ? time : date).format(until)}.`,
    );
  });

  test("a message that does not wait has no line and no actions", () => {
    renderTimeline({
      messages: [
        message(1, { from: IMPL.id, to: [REVIEWER.id] }),
        message(2, { from: IMPL.id, to: [], kind: "fyi", routingState: "stored_only" }),
        message(3, { from: IMPL.id, to: [REVIEWER.id], routingState: "capped" }),
      ],
    });
    for (const seq of [1, 2, 3]) {
      expect(row(seq).querySelector(".timeline-needs")).toBeNull();
      expect(
        within(row(seq)).queryByRole("button", { name: `Deliver message #${seq}` }),
      ).toBeNull();
    }
    expect(within(row(3)).getByText(/^Held by the depth cap/)).toBeTruthy();
  });
});

describe("the actions on a message that waits (design-m5 5.6, 15.4)", () => {
  test("each state that waits has the three buttons; a closed room has none", () => {
    const { update } = renderTimeline({
      messages: [waits(1), waits(2, { routingState: "needs_human" })],
    });
    for (const seq of [1, 2]) {
      const buttons = within(row(seq)).getAllByRole("button");
      expect(buttons.map((button) => button.textContent)).toEqual([
        "Deliver",
        "Redirect…",
        "Dismiss…",
      ]);
      expect(buttons.map((button) => button.getAttribute("aria-label"))).toEqual([
        `Deliver message #${seq}`,
        `Redirect message #${seq}`,
        `Dismiss message #${seq}`,
      ]);
    }
    update({ room: summary({ hasModerator: true, state: "closed" }) });
    expect(notice(1)).toBe(WAITING_FOR_MODERATOR_TEXT);
    expect(within(row(1)).queryAllByRole("button")).toEqual([]);
    expect(within(row(2)).queryAllByRole("button")).toEqual([]);
  });

  test("Deliver sends allow", async () => {
    const { onDecide } = renderTimeline({ messages: [waits(1)] });
    await settle(() =>
      fireEvent.click(within(row(1)).getByRole("button", { name: "Deliver message #1" })),
    );
    expect(onDecide.mock.calls).toEqual([[1, { action: "allow" }]]);
    // The focused control went away with the decision of the core: the focus is on the message.
    expect(document.activeElement).toBe(row(1));
  });

  test("Deliver is disabled for a message that names no active agent, with the hint", () => {
    renderTimeline({
      messages: [
        waits(1, { to: [] }),
        waits(2, { to: [GONE.id] }),
        waits(3, { to: [MOD.id] }),
        waits(4, { to: [GONE.id, REVIEWER.id] }),
      ],
    });
    for (const seq of [1, 2]) {
      const deliver = within(row(seq)).getByRole("button", { name: `Deliver message #${seq}` });
      expect(deliver).toHaveProperty("disabled", true);
      const hint = document.getElementById(deliver.getAttribute("aria-describedby") ?? "");
      expect(hint?.textContent).toBe(DELIVER_NONE_TEXT);
      expect(DELIVER_NONE_TEXT).toBe("This message names no agent. Redirect it.");
    }
    // The human can deliver to the moderator when the sender named it (design-m5 5.6).
    for (const seq of [3, 4]) {
      expect(
        within(row(seq)).getByRole("button", { name: `Deliver message #${seq}` }),
      ).toHaveProperty("disabled", false);
      expect(within(row(seq)).queryByText(DELIVER_NONE_TEXT)).toBeNull();
    }
  });

  test("Redirect lists each active agent but the sender, and sends the reason", async () => {
    const { onDecide } = renderTimeline({ messages: [waits(1)] });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Redirect message #1" }));
    const form = within(row(1)).getByRole("form", { name: "Redirect message #1" });
    expect(within(form).getByRole("group", { name: "Recipients" })).toBeTruthy();
    const boxes = within(form).getAllByRole("checkbox");
    expect(boxes.map((box) => box.closest("label")?.textContent)).toEqual(["mod", "reviewer"]);
    const reason = within(form).getByLabelText("Reason (optional)");
    expect(within(form).getByText(REASON_HINT)).toBeTruthy();
    expect(REASON_HINT).toBe(
      "The sender is told in each case. With no reason it learns only what you did.",
    );
    expect(reason.getAttribute("aria-describedby")).toContain(
      within(form).getByText(REASON_HINT).id,
    );
    const submit = within(form).getByRole("button", { name: "Redirect" });
    expect(submit).toHaveProperty("disabled", true);
    fireEvent.click(within(form).getByRole("checkbox", { name: "mod" }));
    fireEvent.change(reason, { target: { value: "the moderator knows" } });
    await settle(() => fireEvent.click(submit));
    expect(onDecide.mock.calls).toEqual([
      [1, { action: "redirect", to: ["mod"], reason: "the moderator knows" }],
    ]);
    expect(within(row(1)).queryByRole("form")).toBeNull();
  });

  test("Redirect with no reason sends null; a reason of spaces is no reason", async () => {
    const { onDecide } = renderTimeline({ messages: [waits(1)] });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Redirect message #1" }));
    const form = within(row(1)).getByRole("form");
    fireEvent.click(within(form).getByRole("checkbox", { name: "reviewer" }));
    fireEvent.change(within(form).getByLabelText("Reason (optional)"), {
      target: { value: "   " },
    });
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Redirect" })));
    expect(onDecide.mock.calls).toEqual([
      [1, { action: "redirect", to: ["reviewer"], reason: null }],
    ]);
  });

  test("Dismiss sends refuse, with a reason and with none", async () => {
    const { onDecide } = renderTimeline({ messages: [waits(1), waits(2)] });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Dismiss message #1" }));
    let form = within(row(1)).getByRole("form", { name: "Dismiss message #1" });
    expect(within(form).getByText(REASON_HINT)).toBeTruthy();
    expect(within(form).queryByRole("checkbox")).toBeNull();
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Dismiss" })));
    fireEvent.click(within(row(2)).getByRole("button", { name: "Dismiss message #2" }));
    form = within(row(2)).getByRole("form", { name: "Dismiss message #2" });
    fireEvent.change(within(form).getByLabelText("Reason (optional)"), {
      target: { value: "done already" },
    });
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Dismiss" })));
    expect(onDecide.mock.calls).toEqual([
      [1, { action: "refuse", reason: null }],
      [2, { action: "refuse", reason: "done already" }],
    ]);
  });

  test("a reason over the limit blocks the action and says so", () => {
    renderTimeline({ messages: [waits(1)] });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Dismiss message #1" }));
    const form = within(row(1)).getByRole("form");
    const reason = within(form).getByLabelText("Reason (optional)");
    // Each emoji is one character for the hub (a Unicode scalar value).
    fireEvent.change(reason, { target: { value: "😀".repeat(NOTE_LIMIT) } });
    expect(within(form).getByRole("button", { name: "Dismiss" })).toHaveProperty("disabled", false);
    fireEvent.change(reason, { target: { value: "😀".repeat(NOTE_LIMIT + 1) } });
    expect(within(form).getByRole("button", { name: "Dismiss" })).toHaveProperty("disabled", true);
    expect(within(form).getByText(/too long/)).toBeTruthy();
  });

  test.each([
    [
      "DecideEarlierFirst",
      "decide message #10 first: it is an earlier message of the same sender that waits",
      "Decide message #10 first: it is an earlier message of the same sender that waits.",
    ],
    [
      "NothingToAllow",
      "message #1 names no agent that can get it; use redirect or refuse",
      "Message #1 names no agent that can get it; use redirect or refuse.",
    ],
  ])("an error of the hub (%s) shows under the buttons", async (_name, text, shown) => {
    const { onDecide } = renderTimeline({
      messages: [waits(1)],
      onDecide: () => Promise.reject(new CoreError("invalid", text)),
    });
    await settle(() =>
      fireEvent.click(within(row(1)).getByRole("button", { name: "Deliver message #1" })),
    );
    expect(onDecide).toHaveBeenCalledTimes(1);
    const alert = within(row(1)).getByRole("alert");
    expect(alert.textContent).toBe(shown);
    // Under the buttons, in the controls of the message.
    const buttons = within(row(1)).getByRole("button", {
      name: "Deliver message #1",
    }).parentElement;
    expect(
      (buttons?.compareDocumentPosition(alert) ?? 0) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).not.toBe(0);
  });

  test("an error in a form keeps its values", async () => {
    renderTimeline({
      messages: [waits(1)],
      onDecide: () => Promise.reject(new CoreError("invalid", "already decided by mod")),
    });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Dismiss message #1" }));
    const form = within(row(1)).getByRole("form");
    fireEvent.change(within(form).getByLabelText("Reason (optional)"), {
      target: { value: "no need" },
    });
    await settle(() => fireEvent.click(within(form).getByRole("button", { name: "Dismiss" })));
    expect(within(row(1)).getByRole("alert").textContent).toBe("Already decided by mod.");
    expect(within(form).getByLabelText("Reason (optional)")).toHaveProperty("value", "no need");
  });

  test("two clicks before a render send one command (the ref guard)", async () => {
    const answer = deferred<void>();
    const { onDecide } = renderTimeline({ messages: [waits(1)], onDecide: () => answer.promise });
    const deliver = within(row(1)).getByRole("button", { name: "Deliver message #1" });
    // In one act, React renders after both clicks: the button is not disabled yet.
    act(() => {
      deliver.click();
      deliver.click();
    });
    expect(onDecide).toHaveBeenCalledTimes(1);
    await settle(() => answer.resolve());
  });

  test("the moderator decides while a form of the human is open: the focus goes to the message", () => {
    const { update } = renderTimeline({ messages: [waits(1)] });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Dismiss message #1" }));
    const reason = within(row(1)).getByLabelText("Reason (optional)");
    reason.focus();
    fireEvent.change(reason, { target: { value: "half typed" } });
    update({
      messages: [waits(1, { routingState: "routed", decision: decision({ to: [REVIEWER.id] }) })],
    });
    expect(within(row(1)).queryByRole("form")).toBeNull();
    expect(document.activeElement).toBe(row(1));
  });

  test("the time limit changes the state: the open form, its reason and the focus stay", () => {
    const { update } = renderTimeline({ messages: [waits(1)] });
    fireEvent.click(within(row(1)).getByRole("button", { name: "Redirect message #1" }));
    fireEvent.click(within(row(1)).getByRole("checkbox", { name: "reviewer" }));
    const reason = within(row(1)).getByLabelText("Reason (optional)");
    reason.focus();
    fireEvent.change(reason, { target: { value: "half typed" } });
    update({ messages: [waits(1, { routingState: "needs_human" })] });
    expect(notice(1)).toBe(NOT_DECIDED_TEXT);
    const form = within(row(1)).getByRole("form", { name: "Redirect message #1" });
    expect(within(form).getByLabelText("Reason (optional)")).toHaveProperty("value", "half typed");
    expect(within(form).getByRole("checkbox", { name: "reviewer" })).toHaveProperty(
      "checked",
      true,
    );
    expect(document.activeElement).toBe(within(form).getByLabelText("Reason (optional)"));
  });

  test("a message whose sender is not an agent shows no wait line and no actions", () => {
    renderTimeline({
      messages: [
        message(1, { from: HUMAN.id, to: [], routingState: "needs_routing" }),
        message(2, { from: "nobody-known", to: [], routingState: "needs_human" }),
      ],
    });
    for (const seq of [1, 2]) {
      expect(row(seq).querySelector(".timeline-needs")).toBeNull();
      expect(within(row(seq)).queryByRole("button")).toBeNull();
    }
  });

  test("while a call runs, each action is disabled, and two clicks send one command", async () => {
    const answer = deferred<void>();
    const { onDecide } = renderTimeline({ messages: [waits(1)], onDecide: () => answer.promise });
    const deliver = within(row(1)).getByRole("button", { name: "Deliver message #1" });
    fireEvent.click(deliver);
    fireEvent.click(deliver);
    expect(onDecide).toHaveBeenCalledTimes(1);
    for (const name of ["Deliver message #1", "Redirect message #1", "Dismiss message #1"]) {
      expect(within(row(1)).getByRole("button", { name })).toHaveProperty("disabled", true);
    }
    await settle(() => answer.resolve());
  });

  test("the decision from the core replaces the actions", () => {
    const { update } = renderTimeline({ messages: [waits(1)] });
    update({
      messages: [
        waits(1, {
          routingState: "routed",
          decision: decision({ decidedBy: HUMAN.id, to: [REVIEWER.id] }),
        }),
      ],
    });
    expect(row(1).querySelector(".timeline-needs")).toBeNull();
    expect(row(1).querySelector(".timeline-allowed")?.textContent).toBe("Delivered by you.");
  });
});

describe("the lines of a decided message (design-m5 15.4)", () => {
  test("allow: in the header, with no decision line", () => {
    renderTimeline({
      messages: [
        waits(1, { routingState: "routed", decision: decision({ to: [REVIEWER.id] }) }),
        waits(2, {
          routingState: "routed",
          decision: decision({ decidedBy: HUMAN.id, to: [REVIEWER.id] }),
        }),
      ],
    });
    const header = (seq: number) => row(seq).querySelector(".timeline-header");
    expect(header(1)?.querySelector(".timeline-allowed")?.textContent).toBe("Allowed by mod.");
    expect(header(2)?.querySelector(".timeline-allowed")?.textContent).toBe("Delivered by you.");
    expect(row(1).querySelector(".timeline-decision")).toBeNull();
    expect(row(2).querySelector(".timeline-decision")).toBeNull();
    // The name is isolated.
    expect(header(1)?.querySelector(".timeline-allowed bdi")?.textContent).toBe("mod");
  });

  test("redirect by the moderator: the new and the left-out recipients, then the reason", () => {
    renderTimeline({
      messages: [
        waits(1, {
          to: [REVIEWER.id, GONE.id],
          routingState: "routed",
          decision: decision({
            action: "redirect",
            to: [IMPL.id, REVIEWER.id],
            note: "impl owns it",
          }),
        }),
        waits(2, {
          to: [],
          routingState: "routed",
          decision: decision({ action: "redirect", to: [REVIEWER.id], note: "for review" }),
        }),
      ],
    });
    expect(decisionText(1)).toBe("mod sent this to impl, reviewer and not to gone:");
    expect(row(1).querySelector(".timeline-decision-note")?.textContent).toBe("impl owns it");
    expect(decisionText(2)).toBe("mod sent this to reviewer:");
  });

  test("the moderator that decided is not in the list of left-out recipients", () => {
    renderTimeline({
      messages: [
        waits(1, {
          to: [MOD.id, REVIEWER.id],
          routingState: "routed",
          decision: decision({ action: "redirect", to: [IMPL.id], note: "impl owns it" }),
        }),
      ],
    });
    expect(decisionText(1)).toBe("mod sent this to impl and not to reviewer:");
  });

  test("redirect by the human: with no reason, and with one", () => {
    renderTimeline({
      messages: [
        waits(1, {
          routingState: "routed",
          decision: decision({
            action: "redirect",
            decidedBy: HUMAN.id,
            to: [IMPL.id, MOD.id],
          }),
        }),
        waits(2, {
          routingState: "routed",
          decision: decision({
            action: "redirect",
            decidedBy: HUMAN.id,
            to: [MOD.id],
            note: "ask the moderator",
          }),
        }),
      ],
    });
    expect(decisionText(1)).toBe("You sent this to impl, mod.");
    expect(row(1).querySelector(".timeline-decision-note")).toBeNull();
    expect(decisionText(2)).toBe("You sent this to mod:");
    expect(row(2).querySelector(".timeline-decision-note")?.textContent).toBe("ask the moderator");
  });

  test("refuse: by the moderator with the reason; by the human with and without one", () => {
    renderTimeline({
      messages: [
        waits(1, {
          routingState: "dismissed",
          decision: decision({ action: "refuse", note: "not needed" }),
        }),
        waits(2, {
          routingState: "dismissed",
          decision: decision({ action: "refuse", decidedBy: HUMAN.id }),
        }),
        waits(3, {
          routingState: "dismissed",
          decision: decision({ action: "refuse", decidedBy: HUMAN.id, note: "later" }),
        }),
      ],
    });
    expect(decisionText(1)).toBe("mod refused this:");
    expect(row(1).querySelector(".timeline-decision-note")?.textContent).toBe("not needed");
    expect(decisionText(2)).toBe("You dismissed this.");
    expect(decisionText(3)).toBe("You dismissed this:");
  });

  test("a reason has the Markdown rules of a body (design 8.5)", async () => {
    renderTimeline({
      messages: [
        waits(1, {
          routingState: "dismissed",
          decision: decision({
            action: "refuse",
            note: "**bold** [x](javascript:alert(1)) <img src=x onerror=alert(1)>",
          }),
        }),
      ],
    });
    await settle();
    const note = row(1).querySelector(".timeline-decision-note");
    expect(note?.querySelector("strong")?.textContent).toBe("bold");
    expect(note?.querySelector("a[href]")).toBeNull();
    expect(note?.querySelector("img")).toBeNull();
  });

  test("a decided message of M2 to M4 keeps its line", () => {
    renderTimeline({
      messages: [
        waits(1, {
          routingState: "routed",
          decision: decision({ action: "route", to: [REVIEWER.id] }),
        }),
        waits(2, { routingState: "dismissed", decision: decision({ action: "dismiss" }) }),
        waits(3, { routingState: "answered", decision: decision({ action: "reply" }) }),
      ],
    });
    expect(decisionText(1)).toBe("mod routed this to reviewer.");
    expect(decisionText(2)).toBe("mod dismissed this.");
    expect(decisionText(3)).toBe("mod answered this.");
  });
});

describe("the decision notice (kind decision, design-m5 15.4)", () => {
  const decided = waits(1, {
    routingState: "dismissed",
    decision: decision({ action: "refuse", note: "not needed", noticeSeq: 2 }),
  });
  const theNotice = message(2, {
    from: MOD.id,
    to: [IMPL.id],
    kind: "decision",
    replyTo: 1,
    depth: 1,
    body: "Your message #1 to reviewer was not delivered. Reason: **not needed**",
  });

  test("a muted compact row with its line, its body and Go to", async () => {
    renderTimeline({ messages: [decided, theNotice, message(3)] });
    const box = row(2);
    expect(box.classList).toContain("muted");
    expect(box.classList).toContain("timeline-notice-row");
    expect(box.querySelector(".timeline-notice-line")?.textContent).toMatch(
      /^#2 mod to impl: decision on #1 /,
    );
    expect(box.querySelector(".timeline-header")).toBeNull();
    await settle();
    expect(box.querySelector(".timeline-body strong")?.textContent).toBe("not needed");
    fireEvent.click(within(box).getByRole("button", { name: "Go to #1" }));
    expect(document.activeElement).toBe(row(1));
  });

  test("a notice of the human names you; a notice of a message out of the cache has no Go to", () => {
    renderTimeline({
      messages: [
        { ...theNotice, from: HUMAN.id, replyTo: 1, body: "The human dismissed your message #1." },
      ],
    });
    expect(row(2).querySelector(".timeline-notice-line")?.textContent).toMatch(
      /^#2 You to impl: decision on #1 /,
    );
    expect(within(row(2)).queryByRole("button", { name: "Go to #1" })).toBeNull();
  });

  test("the kind filter offers decision", () => {
    renderTimeline({ messages: [decided, theNotice] });
    const select = screen.getByLabelText("Kind") as HTMLSelectElement;
    expect([...select.options].map((option) => option.value)).toContain("decision");
    fireEvent.change(select, { target: { value: "decision" } });
    expect(screen.getAllByRole("article").map((item) => item.getAttribute("aria-label"))).toEqual([
      "Message #2 from mod",
    ]);
  });
});

describe("the room events of M5 (design-m5 15.4)", () => {
  test.each<[RoomEventKind, string]>([
    [{ type: "moderator_set", member: MOD.id, replaced: false }, "mod is the moderator now."],
    [{ type: "moderator_set", member: MOD.id, replaced: true }, "The moderator was replaced."],
    [
      { type: "gate_notice" },
      "From this version, the moderator decides each message between agents. A room with no moderator holds these messages for you.",
    ],
    [
      { type: "earlier_moderator_replaced", member: MOD.id, worktreePath: null, branch: null },
      "mod now runs with no repository access, in a new session: each moderator does only the work of a moderator. Its earlier session ended.",
    ],
    [
      {
        type: "earlier_moderator_replaced",
        member: MOD.id,
        worktreePath: "/Users/someone/work/.aichatrooms/wt/mod",
        branch: "aichatrooms/mod",
      },
      "mod now runs with no repository access, in a new session: each moderator does only the work of a moderator. Its earlier session ended. Its earlier worktree stays at ~/work/.aichatrooms/wt/mod (branch aichatrooms/mod). The app does not delete it.",
    ],
    [{ type: "routing_escalated", seq: 1 }, "Nobody decided message #1 in time. It needs you now."],
  ])("%o", (kind, text) => {
    renderTimeline({ messages: [waits(1)], events: [roomEvent(1, 1, kind)] });
    const line = document.querySelector(".timeline-event-line");
    // The line, then the time of the event.
    expect(line?.textContent?.startsWith(`${text} `)).toBe(true);
  });
});

/**
 * A timeline whose older pages come from `pages` (the last one first), as
 * the controller gives them: the page is in the cache when the read resolves.
 */
function PagedTimeline(props: {
  pages: MessageView[][];
  reads: () => void;
  first?: MessageView[];
  waiting?: number;
}): JSX.Element {
  const { pages, reads } = props;
  const [cached, setCached] = useState(props.first ?? [message(43), message(44)]);
  return (
    <Timeline
      messages={cached}
      members={MEMBERS}
      events={[]}
      room={summary({ hasModerator: true, waiting: props.waiting ?? 1 })}
      onDecide={() => Promise.resolve()}
      onContinue={() => Promise.resolve()}
      onAnswerClose={() => Promise.resolve()}
      hasOlder={pages.length > 0}
      onLoadOlder={() => {
        reads();
        const page = pages.pop() ?? [];
        setCached((before) => [...page, ...before]);
        return Promise.resolve();
      }}
    />
  );
}

describe("the count of the head (design-m5 15.3)", () => {
  test("no count when nothing waits", () => {
    renderTimeline({ messages: [waits(1)] });
    expect(screen.queryByRole("button", { name: /wait.? for a decision$/ })).toBeNull();
  });

  test("the count adds waiting and needsRouting, and moves to the oldest one", () => {
    const list = [message(1), message(2), waits(3), message(4), waits(5)];
    for (let seq = 6; seq <= 30; seq += 1) {
      list.push(message(seq));
    }
    renderTimeline({
      messages: list,
      room: summary({ hasModerator: true, waiting: 1, needsRouting: 1 }),
    });
    const button = screen.getByRole("button", { name: "2 messages wait for a decision" });
    fireEvent.click(button);
    expect(document.activeElement).toBe(row(3));
  });

  test("one message has the singular text", () => {
    renderTimeline({
      messages: [waits(1, { routingState: "needs_human" })],
      room: summary({ needsRouting: 1 }),
      members: NO_MODERATOR,
    });
    expect(screen.getByRole("button", { name: "1 message waits for a decision" })).toBeTruthy();
  });

  test("a filter that hides the message is cleared by the jump", () => {
    renderTimeline({
      messages: [message(1), waits(2)],
      room: summary({ hasModerator: true, waiting: 1 }),
    });
    fireEvent.change(screen.getByLabelText("Kind"), { target: { value: "fyi" } });
    expect(screen.queryAllByRole("article")).toEqual([]);
    fireEvent.click(screen.getByRole("button", { name: "1 message waits for a decision" }));
    expect(document.activeElement).toBe(row(2));
  });

  test("with no waiting message in the cache, the jump reads the older pages", async () => {
    const pages = [
      [waits(39), message(40)],
      [message(41), message(42)],
    ];
    const reads = vi.fn();
    render(<PagedTimeline pages={pages} reads={reads} />);
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: "1 message waits for a decision" })),
    );
    await settle();
    expect(reads).toHaveBeenCalledTimes(2);
    expect(document.activeElement).toBe(row(39));
  });

  test("the jump goes to the oldest one, also when an older page holds it (review of PR #411)", async () => {
    // The cache has #43 that waits; an older page has #39 that waits; the count is 2.
    const pages = [[waits(39), message(40), message(41), message(42)]];
    const reads = vi.fn();
    render(
      <PagedTimeline pages={pages} reads={reads} first={[waits(43), message(44)]} waiting={2} />,
    );
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: "2 messages wait for a decision" })),
    );
    await settle();
    expect(reads).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(row(39));
  });

  test("with each waiting message in the cache, the jump reads no page", async () => {
    const reads = vi.fn();
    render(
      <PagedTimeline
        pages={[[waits(39)]]}
        reads={reads}
        first={[waits(43), message(44)]}
        waiting={1}
      />,
    );
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: "1 message waits for a decision" })),
    );
    expect(reads).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(row(43));
  });

  test("a read that brings no older message ends the seek", async () => {
    const onLoadOlder = vi.fn(() => Promise.resolve());
    renderTimeline({
      messages: [message(40), message(41)],
      room: summary({ hasModerator: true, waiting: 1 }),
      onLoadOlder,
      hasOlder: true,
    });
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: "1 message waits for a decision" })),
    );
    await settle();
    expect(onLoadOlder).toHaveBeenCalledTimes(1);
  });
});

describe("Continue with the gate (design-m5 16)", () => {
  test.each([
    "decide message #3 first: it is an earlier message of the same sender that waits",
    "message #4 names no agent that can get it; use redirect or refuse",
  ])("Continue shows the error of the hub: %s", async (text) => {
    const { onContinue } = renderTimeline({
      messages: [waits(3), waits(4, { routingState: "capped" })],
      events: [roomEvent(1, 4, { type: "depth_capped", seq: 4, depth: 13, cap: 12 })],
      onContinue: () => Promise.reject(new CoreError("invalid", text)),
    });
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: "Continue message #4" })),
    );
    expect(onContinue).toHaveBeenCalledWith(4);
    const box = document.querySelector(".timeline-event-depth_capped") as HTMLElement;
    expect(within(box).getByRole("alert").textContent).toBe(
      `${text.charAt(0).toUpperCase()}${text.slice(1)}.`,
    );
  });
});
