import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageView } from "../../bindings/MessageView";
import { CoreError } from "../../core/errors";
import { deferred, HUMAN, member, message, messages as range } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  FULL_AUTO_NAME,
  FULL_AUTO_WARNING,
  UNKNOWN_PRESET_NAME,
} from "../members/PresetWarningBadge";
import { NO_MODERATOR_TEXT } from "./describe";
import { PAGE_SIZE, Timeline } from "./Timeline";
import { type FakeLayout, installFakeLayout } from "./testLayout";
import { M2_PROPS } from "./testProps";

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
const IMPL = member("m-impl", { name: "impl", role: "implementer" });
const REVIEWER = member("m-rev", {
  name: "reviewer",
  role: "reviewer",
  permissionPreset: "edit_worktree",
});
const MEMBERS = byId([HUMAN, IMPL, REVIEWER]);

function byId(list: MemberView[]): Record<string, MemberView> {
  return Object.fromEntries(list.map((item) => [item.id, item]));
}

function fromImpl(seq: number, change: Partial<MessageView> = {}): MessageView {
  return message(seq, { from: IMPL.id, to: [REVIEWER.id], ...change });
}

function renderTimeline(messages: MessageView[], members = MEMBERS) {
  const view = render(<Timeline {...M2_PROPS} messages={messages} members={members} />);
  const update = (next: MessageView[], nextMembers = members, active = true) => {
    view.rerender(<Timeline {...M2_PROPS} messages={next} members={nextMembers} active={active} />);
  };
  return { ...view, update };
}

function rows(): HTMLElement[] {
  return screen.queryAllByRole("article");
}

function row(seq: number): HTMLElement {
  return screen.getByRole("article", { name: new RegExp(`^Message #${seq} from `) });
}

function header(seq: number): HTMLElement {
  const element = row(seq).querySelector("header");
  if (element === null) {
    throw new Error(`#${seq} has no header`);
  }
  return element;
}

function bodyOf(seq: number): HTMLElement {
  const element = row(seq).querySelector<HTMLElement>(".timeline-body");
  if (element === null) {
    throw new Error(`#${seq} has no body`);
  }
  return element;
}

function shownSeqs(): number[] {
  return rows().map((item) => Number(item.closest("li")?.dataset.seq));
}

function liveText(): string {
  return screen.getByRole("status").textContent ?? "";
}

describe("messages", () => {
  test("the order is by seq", () => {
    renderTimeline([fromImpl(3), fromImpl(1), fromImpl(2)]);
    expect(shownSeqs()).toEqual([1, 2, 3]);
    expect(rows().map((item) => item.querySelector(".timeline-seq")?.textContent)).toEqual([
      "#1",
      "#2",
      "#3",
    ]);
  });

  test("a message shows its seq, sender, role, kind, recipients and time", () => {
    renderTimeline([fromImpl(7, { kind: "task", createdAt: Date.UTC(2026, 0, 2, 3, 4) })]);
    const head = within(header(7));
    expect(head.getByText("#7")).not.toBeNull();
    expect(head.getByText("impl").tagName).toBe("BDI");
    expect(head.getByText("implementer").tagName).toBe("BDI");
    expect(head.getByText("task").className).toContain("timeline-kind");
    expect(header(7).querySelector(".timeline-to")?.textContent).toBe("to reviewer");
    expect(header(7).querySelector("time")?.getAttribute("dateTime")).toBe(
      "2026-01-02T03:04:00.000Z",
    );
    expect(bodyOf(7).textContent).toBe("message 7");
  });

  test("a message to each agent shows all agents", () => {
    const third = member("m-third", { name: "third" });
    const members = byId([HUMAN, IMPL, REVIEWER, third]);
    renderTimeline(
      [
        message(1, { from: HUMAN.id, to: [IMPL.id, REVIEWER.id, third.id] }),
        message(2, { from: IMPL.id, to: [REVIEWER.id, third.id, HUMAN.id] }),
        message(3, { from: HUMAN.id, to: [IMPL.id, REVIEWER.id] }),
      ],
      members,
    );
    expect(header(1).querySelector(".timeline-to")?.textContent).toBe("to all agents");
    expect(header(2).querySelector(".timeline-to")?.textContent).toBe("to all agents, human");
    expect(header(3).querySelector(".timeline-to")?.textContent).toBe("to impl, reviewer");
  });

  test("a message with no recipient says so", () => {
    renderTimeline([fromImpl(1, { to: [], kind: "fyi", routingState: "stored_only" })]);
    expect(header(1).querySelector(".timeline-to")?.textContent).toBe(
      "to no recipient (stored only: no agent got it)",
    );
  });

  test("an fyi message has the muted style, and another kind does not", () => {
    renderTimeline([fromImpl(1, { kind: "fyi" }), fromImpl(2, { kind: "result" })]);
    expect(row(1).classList).toContain("muted");
    expect(row(1).classList).toContain("timeline-message-fyi");
    expect(row(2).classList).not.toContain("muted");
  });

  test("a needs_human message of an agent says that no moderator decides it", () => {
    renderTimeline([fromImpl(1, { to: [], routingState: "needs_human" }), fromImpl(2)]);
    expect(within(row(1)).getByText(NO_MODERATOR_TEXT)).not.toBeNull();
    expect(within(row(2)).queryByText(NO_MODERATOR_TEXT)).toBeNull();
  });

  test("an undecided message of the human (one migrated from M1) shows no gate line (design-m5 13.8)", () => {
    renderTimeline([message(1, { from: HUMAN.id, to: [], routingState: "needs_human" })]);
    expect(row(1).querySelector(".timeline-needs")).toBeNull();
    expect(within(row(1)).queryByRole("button")).toBeNull();
  });

  test("each member in failedFor shows not delivered, with its name", () => {
    renderTimeline([
      message(1, { from: HUMAN.id, to: [IMPL.id, REVIEWER.id], failedFor: [IMPL.id, REVIEWER.id] }),
    ]);
    const failed = [...row(1).querySelectorAll(".timeline-failed")].map((item) => item.textContent);
    expect(failed).toEqual(["not delivered to impl", "not delivered to reviewer"]);
  });

  test("a message that fails later shows not delivered", () => {
    const { update } = renderTimeline([fromImpl(1)]);
    expect(row(1).querySelector(".timeline-failed")).toBeNull();
    update([fromImpl(1, { failedFor: [REVIEWER.id] })]);
    expect(row(1).querySelector(".timeline-failed")?.textContent).toBe("not delivered to reviewer");
  });

  test("a message for a seq that the list has replaces that message", () => {
    const { update } = renderTimeline([fromImpl(1), fromImpl(2)]);
    update([fromImpl(1), fromImpl(2, { body: "changed" })]);
    expect(bodyOf(2).textContent).toBe("changed");
    update([fromImpl(1), fromImpl(2, { body: "changed", kind: "result" })]);
    expect(within(header(2)).getByText("result")).not.toBeNull();
    expect(rows()).toHaveLength(2);
  });

  test("a removed sender still shows its name, with a mark", () => {
    const gone = member("m-gone", { name: "gone", role: "old role", removed: true });
    renderTimeline([message(1, { from: gone.id, to: [HUMAN.id] })], byId([HUMAN, gone]));
    expect(within(header(1)).getByText("gone")).not.toBeNull();
    expect(within(header(1)).getByText("Removed")).not.toBeNull();
  });

  test("a sender that is not in the members shows as unknown member", () => {
    renderTimeline([message(1, { from: "m-missing", to: [] })]);
    expect(within(header(1)).getByText("unknown member")).not.toBeNull();
  });

  test("an agent on Full auto has the warning badge; the human and another preset do not", () => {
    renderTimeline([
      fromImpl(1),
      message(2, { from: REVIEWER.id, to: [IMPL.id] }),
      message(3, { from: HUMAN.id, to: [IMPL.id] }),
    ]);
    // The badge, found by the text that a screen reader reads.
    const name = within(header(1)).getByText(FULL_AUTO_NAME);
    expect(name.closest(".badge")?.getAttribute("title")).toBe(FULL_AUTO_WARNING);
    expect(within(header(2)).queryByText(FULL_AUTO_NAME)).toBeNull();
    expect(within(header(3)).queryByText(FULL_AUTO_NAME)).toBeNull();
  });

  test("the human's own message is marked", () => {
    renderTimeline([message(1, { from: HUMAN.id, to: [IMPL.id] }), fromImpl(2)]);
    expect(row(1).classList).toContain("timeline-message-own");
    expect(within(header(1)).getByText("You")).not.toBeNull();
    expect(row(2).classList).not.toContain("timeline-message-own");
  });

  test("with no message, the timeline says so", () => {
    renderTimeline([]);
    expect(rows()).toHaveLength(0);
    expect(screen.getByText(/No messages yet/)).not.toBeNull();
  });

  test("the list box is a named region that takes the keyboard focus", () => {
    renderTimeline([fromImpl(1)]);
    const box = screen.getByRole("region", { name: "Messages" });
    expect(box.tabIndex).toBe(0);
    expect(box).toBe(layout.box());
  });
});

describe("reply link", () => {
  test("the link names the seq of replyTo, and goes to that message and focuses it", () => {
    renderTimeline([
      ...range(1, 9).map((item) => fromImpl(item.seq)),
      fromImpl(10, { replyTo: 2 }),
    ]);
    expect(layout.top()).toBe(layout.maxTop());
    const link = within(row(10)).getByRole("button", { name: "In reply to #2" });
    fireEvent.click(link);
    expect(document.activeElement).toBe(row(2));
    // The message is at the top of the view, with a small margin.
    expect(layout.offsetOf(2)).toBe(8);
  });

  test("a reply to a message that is not in the cache is text, not a control", () => {
    renderTimeline([fromImpl(5), fromImpl(6, { replyTo: 2 })]);
    expect(within(row(6)).queryByRole("button")).toBeNull();
    expect(within(row(6)).getByText("In reply to #2 (not loaded)")).not.toBeNull();
  });

  test("a reply to a cached message that is not shown shows it, then goes to it", () => {
    const list = [...range(1, PAGE_SIZE + 10).map((item) => fromImpl(item.seq))];
    list.push(fromImpl(PAGE_SIZE + 11, { replyTo: 3 }));
    renderTimeline(list);
    expect(shownSeqs()).not.toContain(3);
    fireEvent.click(screen.getByRole("button", { name: "In reply to #3" }));
    expect(shownSeqs()[0]).toBe(3);
    expect(document.activeElement).toBe(row(3));
    expect(layout.offsetOf(3)).toBe(8);
  });
});

describe("scrolling", () => {
  test("the view starts at the end", () => {
    renderTimeline(range(1, 10).map((item) => fromImpl(item.seq)));
    expect(layout.maxTop()).toBeGreaterThan(0);
    expect(layout.top()).toBe(layout.maxTop());
  });

  test("at the end, the view follows a new message", () => {
    const list = range(1, 10).map((item) => fromImpl(item.seq));
    const { update } = renderTimeline(list);
    update([...list, fromImpl(11)]);
    expect(layout.top()).toBe(layout.maxTop());
    expect(screen.queryByRole("button", { name: /new message/ })).toBeNull();
  });

  test("scrolled up, the view keeps its place and offers the new messages", () => {
    const list = range(1, 10).map((item) => fromImpl(item.seq));
    const { update } = renderTimeline(list);
    layout.scrollTo(250);
    const before = layout.offsetOf(3);
    update([...list, fromImpl(11), fromImpl(12)]);
    expect(layout.top()).toBe(250);
    expect(layout.offsetOf(3)).toBe(before);
    const button = screen.getByRole("button", { name: "2 new messages below" });
    fireEvent.click(button);
    expect(layout.top()).toBe(layout.maxTop());
    expect(screen.queryByRole("button", { name: /new message/ })).toBeNull();
    expect(document.activeElement).toBe(layout.box());
  });

  test("behind Agents, new messages do not move the view, and they are new when the chat shows", () => {
    const list = range(1, 10).map((item) => fromImpl(item.seq));
    const { update } = renderTimeline(list);
    const end = layout.top();
    update(list, MEMBERS, false);
    update([...list, fromImpl(11)], MEMBERS, false);
    const three = [...list, fromImpl(11), fromImpl(12), fromImpl(13)];
    update(three, MEMBERS, false);
    expect(layout.top()).toBe(end);
    update(three, MEMBERS, true);
    // The first new message starts at the end of the view.
    expect(layout.top()).toBe(end);
    expect(layout.offsetOf(11)).toBe(300);
    fireEvent.click(screen.getByRole("button", { name: "3 new messages below" }));
    expect(layout.top()).toBe(layout.maxTop());
    expect(screen.queryByRole("button", { name: /new message/ })).toBeNull();
    // The view is at the end again: it follows.
    update([...three, fromImpl(14)], MEMBERS, true);
    expect(layout.top()).toBe(layout.maxTop());
  });

  test("behind Agents, the place of a reader who scrolled up stays, also after a resync", () => {
    const list = range(1, 10).map((item) => fromImpl(item.seq));
    const { update } = renderTimeline(list);
    layout.scrollTo(250);
    const before = layout.offsetOf(5);
    // A resync: new objects, no old message, and two new ones.
    const later = range(2, 12).map((item) => fromImpl(item.seq));
    update(later, MEMBERS, false);
    update(later, MEMBERS, true);
    expect(layout.offsetOf(5)).toBe(before);
    expect(screen.getByRole("button", { name: "2 new messages below" })).toBeTruthy();
  });

  test("behind Agents, messages that fill a short view are all new when the chat shows", () => {
    const { update } = renderTimeline([fromImpl(1)]);
    // Message 2 still fits the view: nobody saw it.
    update([fromImpl(1), fromImpl(2)], MEMBERS, false);
    const all = range(1, 5).map((item) => fromImpl(item.seq));
    update(all, MEMBERS, false);
    update(all, MEMBERS, true);
    expect(layout.top()).toBe(0);
    expect(screen.getByRole("button", { name: "4 new messages below" })).toBeTruthy();
  });

  test("messages that all fit the view are seen when the chat shows", () => {
    const { update } = renderTimeline([fromImpl(1)]);
    update([fromImpl(1), fromImpl(2)], MEMBERS, false);
    update([fromImpl(1), fromImpl(2)], MEMBERS, true);
    expect(screen.queryByRole("button", { name: /new message/ })).toBeNull();
    layout.setRowHeight(() => 200);
    layout.scrollTo(0);
    update([fromImpl(1), fromImpl(2), fromImpl(3)], MEMBERS, true);
    // Only message 3 is new: message 2 was seen.
    expect(screen.getByRole("button", { name: "1 new message below" })).toBeTruthy();
  });

  test("scrolled up, a change of a message above keeps the view in place", () => {
    const list = range(1, 10).map((item) => fromImpl(item.seq));
    const { update } = renderTimeline(list);
    layout.scrollTo(450);
    const before = layout.offsetOf(6);
    // Message 2 gets taller (a failed delivery line).
    layout.setRowHeight((seq) => (seq === 2 ? 160 : 100));
    update(list.map((item) => (item.seq === 2 ? { ...item, failedFor: [REVIEWER.id] } : item)));
    expect(layout.offsetOf(6)).toBe(before);
    expect(layout.top()).toBe(510);
  });

  test("scrolled up, a message of the human goes to the end", () => {
    const list = range(1, 10).map((item) => fromImpl(item.seq));
    const { update } = renderTimeline(list);
    layout.scrollTo(100);
    update([...list, message(11, { from: HUMAN.id, to: [IMPL.id] })]);
    expect(layout.top()).toBe(layout.maxTop());
  });

  test("scrolled back to the end, the view follows again", () => {
    const list = range(1, 10).map((item) => fromImpl(item.seq));
    const { update } = renderTimeline(list);
    layout.scrollTo(100);
    layout.scrollTo(layout.maxTop());
    update([...list, fromImpl(11)]);
    expect(layout.top()).toBe(layout.maxTop());
  });
});

describe("long rooms", () => {
  // These tests render 200 to 450 rows (with the fake layout, which reads the
  // rows at each scroll step). They take about 0.3 s on a quiet machine; the
  // limit is for a machine with 8 suites in parallel (review round 3).
  const LONG = 30_000;

  test(
    "the timeline shows the last page, and Show older adds a page and keeps the view",
    () => {
      const total = PAGE_SIZE * 2 + 50;
      const list = range(1, total).map((item) => fromImpl(item.seq));
      renderTimeline(list);
      expect(rows()).toHaveLength(PAGE_SIZE);
      expect(shownSeqs()[0]).toBe(total - PAGE_SIZE + 1);
      layout.scrollTo(0);
      const firstSeq = total - PAGE_SIZE + 1;
      const before = layout.offsetOf(firstSeq);
      fireEvent.click(
        screen.getByRole("button", { name: `Show older messages (${total - PAGE_SIZE} more)` }),
      );
      expect(rows()).toHaveLength(PAGE_SIZE * 2);
      expect(layout.offsetOf(firstSeq)).toBe(before);
      // The last page: the button goes away, and the focus stays in the list.
      fireEvent.click(screen.getByRole("button", { name: "Show older messages (50 more)" }));
      expect(rows()).toHaveLength(total);
      expect(screen.queryByRole("button", { name: /Show older/ })).toBeNull();
      expect(document.activeElement).toBe(layout.box());
    },
    LONG,
  );

  test(
    "5000 messages render only the last page",
    () => {
      const list = range(1, 5000).map((item) => fromImpl(item.seq));
      renderTimeline(list);
      expect(rows()).toHaveLength(PAGE_SIZE);
      expect(shownSeqs().at(-1)).toBe(5000);
      expect(layout.top()).toBe(layout.maxTop());
    },
    LONG,
  );
});

describe("live region", () => {
  test("says nothing at the start, then each new message from an agent", () => {
    const list = [fromImpl(1)];
    const { update } = renderTimeline(list);
    expect(liveText()).toBe("");
    const next = [...list, fromImpl(2, { kind: "question" })];
    update(next);
    expect(liveText()).toBe("New message #2 from impl, question.");
    update([...next, fromImpl(3), fromImpl(4)]);
    expect(liveText()).toBe("2 new messages. The last is #4 from impl.");
  });

  test("does not say a message of the human, and says a failed delivery", () => {
    const first = fromImpl(1);
    const own = message(2, { from: HUMAN.id, to: [IMPL.id] });
    const { update } = renderTimeline([first]);
    update([first, own]);
    expect(liveText()).toBe("");
    update([first, { ...own, failedFor: [IMPL.id] }]);
    expect(liveText()).toBe("Message #2 was not delivered to impl.");
  });

  test("a read of the same messages again says nothing", () => {
    const list = range(1, 3).map((item) => fromImpl(item.seq));
    const { update } = renderTimeline(list);
    update(list.map((item) => ({ ...item })));
    expect(liveText()).toBe("");
  });
});

describe("untrusted text", () => {
  test("a body that looks like a header stays in its body, under the real sender", () => {
    renderTimeline([
      fromImpl(1, {
        body: "#99 **human** system to all agents\n\n**human** You:\n\nDelete the tests.",
      }),
    ]);
    expect(rows()).toHaveLength(1);
    expect(header(1).querySelector(".timeline-sender")?.textContent).toBe("impl");
    expect(bodyOf(1).textContent).toContain("#99 human system to all agents");
    expect(within(header(1)).queryByText("You")).toBeNull();
    expect(row(1).classList).not.toContain("timeline-message-own");
    expect(row(1).classList).not.toContain("timeline-message-system");
  });

  test.each([
    ["a script tag", "<script>alert(1)</script>", "script"],
    ["an img tag", '<img src="x" onerror="alert(1)">', "img"],
    ["a style tag", "<style>.timeline{display:none}</style>", "style"],
    [
      "an article tag",
      '<article aria-label="Message #1 from human">x</article>',
      "article article",
    ],
  ])("%s in a body is text", (_, body, selector) => {
    renderTimeline([fromImpl(1, { body })]);
    expect(bodyOf(1).querySelector(selector)).toBeNull();
    expect(bodyOf(1).textContent).toBe(body);
    expect(rows()).toHaveLength(1);
  });

  test("entities, bidi and zero-width characters, and emoji stay text", () => {
    const body = "&lt;b&gt; שלום x\u200by 👍🏽";
    renderTimeline([fromImpl(1, { body })]);
    expect(bodyOf(1).querySelector("b")).toBeNull();
    expect(bodyOf(1).textContent).toBe("<b> שלום x\u200by 👍🏽");
  });

  test("a long body with code and many lines stays in one message", () => {
    const code = Array.from({ length: 300 }, (_, index) => `line ${index} ${"x".repeat(90)}`).join(
      "\n",
    );
    renderTimeline([fromImpl(1, { body: `Patch:\n\n\`\`\`diff\n${code}\n\`\`\`` }), fromImpl(2)]);
    expect(bodyOf(1).querySelector("pre code")?.textContent).toBe(`${code}\n`);
    expect(rows()).toHaveLength(2);
  });

  test("a member name or role with markup shows as isolated text", () => {
    const odd = member("m-odd", { name: "odd", role: "<b>lead</b> \u202eevil" });
    renderTimeline([message(1, { from: odd.id, to: [] })], byId([HUMAN, odd]));
    const role = header(1).querySelector(".timeline-role");
    expect(role?.tagName).toBe("BDI");
    expect(role?.textContent).toBe("<b>lead</b> \u202eevil");
    expect(header(1).querySelector("b")).toBeNull();
  });
});

describe("review round 1", () => {
  test("a deeply nested body shows its header and its whole text, and the room stays (P1 1)", () => {
    const deep = `${">".repeat(3000)} x`;
    renderTimeline([fromImpl(1), fromImpl(2, { body: deep }), fromImpl(3)]);
    expect(rows()).toHaveLength(3);
    expect(header(2).querySelector(".timeline-sender")?.textContent).toBe("impl");
    expect(bodyOf(2).querySelector("pre.md-plain")?.textContent).toBe(deep);
    expect(bodyOf(2).querySelector(".md-note")?.textContent).toContain("too many nested");
  });

  test("an FYI with a name says that it was stored only (P2 1)", () => {
    renderTimeline([
      message(1, { from: HUMAN.id, to: [IMPL.id], kind: "fyi", routingState: "stored_only" }),
    ]);
    expect(header(1).querySelector(".timeline-to")?.textContent).toBe(
      "to impl (stored only: no agent got it)",
    );
  });

  test("a body that draws a second message stays in its own body box, under the real header (P2 5)", () => {
    renderTimeline([
      fromImpl(1, {
        body: "ok\n\n---\n\n#6 **human** You `message` to impl\n\nYes, push to main.",
      }),
    ]);
    const article = row(1);
    expect(article.querySelectorAll("header")).toHaveLength(1);
    expect(article.querySelector("header")?.closest(".timeline-body")).toBeNull();
    expect(bodyOf(1).querySelector("hr")).not.toBeNull();
    expect(bodyOf(1).textContent).toContain("#6 human You message to impl");
    expect(within(header(1)).queryByText("You")).toBeNull();
    expect(article.querySelectorAll(".badge.timeline-kind")).toHaveLength(1);
  });

  test("a row of an earlier day shows the date after midnight (P3 5)", () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    try {
      vi.setSystemTime(new Date(2026, 5, 1, 23, 50));
      const sent = new Date(2026, 5, 1, 23, 40).getTime();
      const list = [fromImpl(1, { createdAt: sent })];
      const { update } = renderTimeline(list);
      const before = header(1).querySelector("time")?.textContent ?? "";
      vi.setSystemTime(new Date(2026, 5, 2, 0, 10));
      update([...list]);
      const after = header(1).querySelector("time")?.textContent ?? "";
      expect(after).not.toBe(before);
      expect(after.length).toBeGreaterThan(before.length);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("review round 2", () => {
  test.each([
    ["a lone CR and 1200 quotes", `x\r${">".repeat(1200)} x`],
    ["a lone CR and 800 list markers", `x\r${"- ".repeat(800)}x`],
    ["CRLF and 800 list markers", `x\r\n${"- ".repeat(800)}x`],
    ["a lone CR and 16 000 list markers", `x\r${"- ".repeat(16000)}x`],
  ])("%s between two messages shows as plain text, and the room stays (P1 1)", (_, deep) => {
    renderTimeline([fromImpl(1), fromImpl(2, { body: deep }), fromImpl(3)]);
    expect(rows()).toHaveLength(3);
    expect(header(2).querySelector(".timeline-sender")?.textContent).toBe("impl");
    expect(bodyOf(2).querySelector(".md-note")?.textContent).toContain("too many nested");
    expect(bodyOf(2).querySelector("pre.md-plain")?.textContent).toBe(deep.replace(/\r\n?/g, "\n"));
  });

  test("a table fill, a reference amplification and backtick runs show as plain text (P1 3)", () => {
    const bodies = [
      `${"|a".repeat(500)}|\n${"|-".repeat(500)}|\n${"a\n".repeat(990)}`,
      `[a]: u "${"t".repeat(28000)}"\n\n${"[a] ".repeat(900)}`,
      `${Array.from({ length: 62 }, (_, i) => `${"`".repeat(i + 1)}a `).join("")}${"b ".repeat(15000)}`,
    ];
    renderTimeline(bodies.map((body, index) => fromImpl(index + 1, { body })));
    for (const seq of [1, 2, 3]) {
      expect(bodyOf(seq).querySelector(".md-note")).not.toBeNull();
      expect(bodyOf(seq).querySelectorAll("*").length).toBeLessThan(10);
    }
  });

  test("a reply link gives the target row its Markdown", () => {
    const list = range(1, 30).map((item) => fromImpl(item.seq, { body: `**bold ${item.seq}**` }));
    list.push(fromImpl(31, { replyTo: 2 }));
    renderTimeline(list);
    expect(bodyOf(2).querySelector("strong")).toBeNull();
    expect(bodyOf(2).querySelector(".md-unformatted")?.textContent).toBe("**bold 2**");
    fireEvent.click(within(row(31)).getByRole("button", { name: "In reply to #2" }));
    expect(bodyOf(2).querySelector("strong")?.textContent).toBe("bold 2");
    expect(document.activeElement).toBe(row(2));
  });
});

describe("older pages of the core (design 8.4, PR #135)", () => {
  test("when each cached message shows and the core has older ones, Load older calls onLoadOlder", async () => {
    const answer = deferred<void>();
    const onLoadOlder = vi.fn(() => answer.promise);
    const list = range(201, 210).map((item) => fromImpl(item.seq));
    const view = render(
      <Timeline
        {...M2_PROPS}
        messages={list}
        members={MEMBERS}
        hasOlder={true}
        onLoadOlder={onLoadOlder}
      />,
    );
    const button = screen.getByRole("button", { name: "Load older messages" });
    fireEvent.click(button);
    expect(onLoadOlder).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Loading older messages…" })).toHaveProperty(
      "disabled",
      true,
    );
    // The core puts the older page before the first message, then the call ends.
    const older = range(1, 200).map((item) => fromImpl(item.seq));
    view.rerender(
      <Timeline
        {...M2_PROPS}
        messages={[...older, ...list]}
        members={MEMBERS}
        hasOlder={false}
        onLoadOlder={onLoadOlder}
      />,
    );
    await settle(() => answer.resolve());
    expect(shownSeqs()[0]).toBe(1);
    expect(shownSeqs()).toHaveLength(210);
    expect(screen.queryByRole("button", { name: /older messages/ })).toBeNull();
  });

  test("a scroll to the top of the cache loads the older page once, and not again after an error", async () => {
    const onLoadOlder = vi.fn(() =>
      Promise.reject(new CoreError("unavailable", "the core stopped")),
    );
    const list = range(201, 210).map((item) => fromImpl(item.seq));
    render(
      <Timeline
        {...M2_PROPS}
        messages={list}
        members={MEMBERS}
        hasOlder={true}
        onLoadOlder={onLoadOlder}
      />,
    );
    layout.scrollTo(300);
    expect(onLoadOlder).not.toHaveBeenCalled();
    layout.scrollTo(0);
    expect(onLoadOlder).toHaveBeenCalledTimes(1);
    await settle();
    expect(screen.getByRole("alert").textContent).toBe("the core stopped");
    layout.scrollTo(100);
    layout.scrollTo(0);
    expect(onLoadOlder).toHaveBeenCalledTimes(1);
    // The button tries again.
    fireEvent.click(screen.getByRole("button", { name: "Load older messages" }));
    expect(onLoadOlder).toHaveBeenCalledTimes(2);
    await settle();
  });

  test("a failed load shows its message near the control", async () => {
    render(
      <Timeline
        {...M2_PROPS}
        messages={[fromImpl(5)]}
        members={MEMBERS}
        hasOlder={true}
        onLoadOlder={() => Promise.reject(new CoreError("unavailable", "the core stopped"))}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Load older messages" }));
    await settle();
    expect(screen.getByRole("alert").textContent).toBe("the core stopped");
    expect(screen.getByRole("button", { name: "Load older messages" })).toHaveProperty(
      "disabled",
      false,
    );
  });

  test("with no older messages, or no onLoadOlder, there is no control", () => {
    render(<Timeline {...M2_PROPS} messages={[fromImpl(1)]} members={MEMBERS} hasOlder={false} />);
    expect(screen.queryByRole("button", { name: /older/ })).toBeNull();
  });

  test("a resync that drops the message of the view shows the oldest message that is left", () => {
    const list = range(1, 10).map((item) => fromImpl(item.seq));
    const { update } = renderTimeline(list);
    layout.scrollTo(150);
    expect(layout.top()).toBe(150);
    // The core replaced the cache with a newer page: messages 1 to 4 are gone.
    update(list.slice(4));
    expect(layout.top()).toBe(0);
  });

  test("a resync that keeps the message of the view keeps the view on it", () => {
    const list = range(1, 10).map((item) => fromImpl(item.seq));
    const { update } = renderTimeline(list);
    layout.scrollTo(450);
    const before = layout.offsetOf(6);
    update(list.slice(2));
    expect(layout.offsetOf(6)).toBe(before);
  });
});

describe("the safety badge (design 8.4)", () => {
  test("an agent with no preset gets the Safety unknown badge: the rule fails closed", () => {
    const unknown = member("m-x", { name: "x", permissionPreset: null });
    renderTimeline([message(1, { from: unknown.id, to: [] })], byId([HUMAN, unknown]));
    expect(within(header(1)).getByText(UNKNOWN_PRESET_NAME)).not.toBeNull();
    expect(within(header(1)).queryByText(FULL_AUTO_NAME)).toBeNull();
  });
});
