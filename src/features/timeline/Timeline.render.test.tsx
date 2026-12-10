// The render cost of the timeline. The Markdown of a body is the costly part,
// so this file replaces the Markdown component with one that counts its
// renders. A new message, or a change of a member, must render only the rows
// that change.

import { act, cleanup, fireEvent, render } from "@testing-library/react";
import type { JSX } from "react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageView } from "../../bindings/MessageView";
import { HUMAN, member, message } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { FULL_AUTO_NAME } from "../members/PresetWarningBadge";
import { FORMATTED_TAIL, PAGE_SIZE, TIMELINE_ERROR_TEXT, Timeline } from "./Timeline";
import { M2_PROPS } from "./testProps";

const counter = vi.hoisted(() => ({
  renders: [] as string[],
  formatted: [] as string[],
  throwFor: null as string | null,
}));

vi.mock("../markdown/Markdown", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../markdown/Markdown")>()),
  Markdown: function CountingMarkdown(props: { body: string; formatted?: boolean }): JSX.Element {
    counter.renders.push(props.body);
    if (props.formatted !== false) {
      counter.formatted.push(props.body);
    }
    if (props.body === counter.throwFor) {
      throw new Error("render failed");
    }
    return <p>{props.body}</p>;
  },
}));

failOnConsoleErrors();

beforeEach(() => {
  counter.renders = [];
  counter.formatted = [];
  counter.throwFor = null;
});

afterEach(() => {
  cleanup();
});

const IMPL = member("m-impl", { name: "impl" });
const REVIEWER = member("m-rev", { name: "reviewer" });

function byId(list: MemberView[]): Record<string, MemberView> {
  return Object.fromEntries(list.map((item) => [item.id, item]));
}

function list(count: number): MessageView[] {
  return Array.from({ length: count }, (_, index) =>
    message(index + 1, { from: index % 2 === 0 ? IMPL.id : REVIEWER.id, to: [HUMAN.id] }),
  );
}

test("the first render parses only the shown page", () => {
  render(<Timeline {...M2_PROPS} messages={list(5000)} members={byId([HUMAN, IMPL, REVIEWER])} />);
  expect(counter.renders).toHaveLength(PAGE_SIZE);
});

test("a new message renders one body", () => {
  const members = byId([HUMAN, IMPL, REVIEWER]);
  const messages = list(50);
  const view = render(<Timeline {...M2_PROPS} messages={messages} members={members} />);
  counter.renders = [];
  view.rerender(
    <Timeline
      {...M2_PROPS}
      messages={[...messages, message(51, { from: IMPL.id })]}
      members={members}
    />,
  );
  expect(counter.renders).toEqual(["message 51"]);
});

test("a change of the state of a member renders no body", () => {
  const messages = list(50);
  const view = render(
    <Timeline {...M2_PROPS} messages={messages} members={byId([HUMAN, IMPL, REVIEWER])} />,
  );
  counter.renders = [];
  const busy = { ...IMPL, state: "running" as const, pendingDeliveries: 3 };
  view.rerender(
    <Timeline {...M2_PROPS} messages={messages} members={byId([HUMAN, busy, REVIEWER])} />,
  );
  expect(counter.renders).toEqual([]);
});

test("a read of the same messages again (new objects) renders no body", () => {
  const members = byId([HUMAN, IMPL, REVIEWER]);
  const messages = list(50);
  const view = render(<Timeline {...M2_PROPS} messages={messages} members={members} />);
  counter.renders = [];
  view.rerender(
    <Timeline {...M2_PROPS} messages={messages.map((item) => ({ ...item }))} members={members} />,
  );
  expect(counter.renders).toEqual([]);
});

test("a failed delivery renders the row of that message only", () => {
  const members = byId([HUMAN, IMPL, REVIEWER]);
  const messages = list(50);
  const view = render(<Timeline {...M2_PROPS} messages={messages} members={members} />);
  counter.renders = [];
  const next = messages.map((item) => (item.seq === 7 ? { ...item, failedFor: [HUMAN.id] } : item));
  view.rerender(<Timeline {...M2_PROPS} messages={next} members={members} />);
  // The double is not `memo`, so it shows each row that renders. The real
  // Markdown component is `memo` and does not parse the same body again.
  expect(counter.renders).toEqual(["message 7"]);
  expect(view.container.querySelector('[data-seq="7"] .timeline-failed')?.textContent).toBe(
    "not delivered to human",
  );
});

test("an error outside a body costs the timeline view, not the room: the messages show as plain text", () => {
  counter.throwFor = "message 2";
  const caught: unknown[] = [];
  const view = render(
    <div>
      <Timeline {...M2_PROPS} messages={list(3)} members={byId([HUMAN, IMPL, REVIEWER])} />
      <p>composer</p>
    </div>,
    { onCaughtError: (error) => caught.push(error) },
  );
  expect(caught).toHaveLength(1);
  expect(view.getByRole("alert").textContent).toContain(TIMELINE_ERROR_TEXT);
  const bodies = [...view.container.querySelectorAll("pre.md-plain")].map(
    (item) => item.textContent,
  );
  expect(bodies).toEqual(["message 1", "message 2", "message 3"]);
  expect(view.container.querySelectorAll(".timeline-sender")[1]?.textContent).toBe("reviewer");
  // The fallback keeps the header: the kind, the recipients and the Full auto badge (review round 2, P3 4).
  const first = view.container.querySelector("article header");
  expect(first?.querySelector(".timeline-kind")?.textContent).toBe("message");
  expect(first?.querySelector(".timeline-to")?.textContent).toBe("to human");
  expect(first?.textContent).toContain(FULL_AUTO_NAME);
  expect(view.getByText("composer")).not.toBeNull();
  // "Show the timeline again" renders the timeline again.
  counter.throwFor = null;
  fireEvent.click(view.getByRole("button", { name: "Show the timeline again" }));
  expect(view.container.querySelectorAll("article")).toHaveLength(3);
  expect(view.queryByRole("alert")).toBeNull();
});

test("200 messages: only the last rows parse their Markdown, the others show plain text (review round 2, P1 3)", () => {
  render(<Timeline {...M2_PROPS} messages={list(200)} members={byId([HUMAN, IMPL, REVIEWER])} />);
  expect(counter.formatted).toHaveLength(FORMATTED_TAIL);
  expect(counter.formatted).toEqual(
    list(200)
      .slice(-FORMATTED_TAIL)
      .map((item) => item.body),
  );
  expect(counter.renders).toHaveLength(200);
});

test("a new message parses its own Markdown, and the older rows keep theirs", () => {
  const members = byId([HUMAN, IMPL, REVIEWER]);
  const messages = list(50);
  const view = render(<Timeline {...M2_PROPS} messages={messages} members={members} />);
  counter.formatted = [];
  counter.renders = [];
  view.rerender(
    <Timeline
      {...M2_PROPS}
      messages={[...messages, message(51, { from: IMPL.id })]}
      members={members}
    />,
  );
  expect(counter.renders).toEqual(["message 51"]);
  expect(counter.formatted).toEqual(["message 51"]);
});

test("a row that comes near the view gets its Markdown (IntersectionObserver)", () => {
  const observers: FakeObserver[] = [];
  class FakeObserver {
    readonly targets = new Set<Element>();
    unobserved = 0;
    disconnected = false;
    constructor(
      readonly callback: (entries: Array<{ isIntersecting: boolean; target: Element }>) => void,
    ) {
      observers.push(this);
    }
    observe(target: Element): void {
      this.targets.add(target);
    }
    unobserve(target: Element): void {
      this.targets.delete(target);
      this.unobserved += 1;
    }
    disconnect(): void {
      this.targets.clear();
      this.disconnected = true;
    }
  }
  vi.stubGlobal("IntersectionObserver", FakeObserver);
  try {
    const view = render(
      <Timeline {...M2_PROPS} messages={list(50)} members={byId([HUMAN, IMPL, REVIEWER])} />,
    );
    const observer = observers[0];
    expect(observer?.targets.size).toBe(50);
    counter.formatted = [];
    const target = view.container.querySelector('[data-seq="10"]');
    if (observer === undefined || target === null) {
      throw new Error("no observer or no row 10");
    }
    act(() => observer.callback([{ isIntersecting: true, target }]));
    expect(counter.formatted).toEqual(["message 10"]);
    // Rows that leave the list (a resync dropped the older part) are no longer watched.
    view.rerender(
      <Timeline
        {...M2_PROPS}
        messages={list(50).slice(20)}
        members={byId([HUMAN, IMPL, REVIEWER])}
      />,
    );
    expect(observer.unobserved).toBe(20);
    expect(observer.targets.size).toBe(30);
    view.unmount();
    expect(observer.disconnected).toBe(true);
  } finally {
    vi.unstubAllGlobals();
  }
});

test("a burst of new rows parses only the tail (round 3 P2 1)", () => {
  const members = byId([HUMAN, IMPL, REVIEWER]);
  const view = render(<Timeline {...M2_PROPS} messages={list(6)} members={members} />);
  counter.formatted = [];
  view.rerender(<Timeline {...M2_PROPS} messages={list(200)} members={members} />);
  expect(counter.formatted).toEqual(
    list(200)
      .slice(-FORMATTED_TAIL)
      .map((item) => item.body),
  );
});

test("a timeline that opened with no message parses only the tail of a burst", () => {
  const members = byId([HUMAN, IMPL, REVIEWER]);
  const view = render(<Timeline {...M2_PROPS} messages={[]} members={members} />);
  view.rerender(<Timeline {...M2_PROPS} messages={list(200)} members={members} />);
  expect(counter.formatted).toHaveLength(FORMATTED_TAIL);
});

test('the rows of "Show older messages" are watched too (round 3 P3 1 g)', () => {
  const observers: Array<{ targets: Set<Element> }> = [];
  class FakeObserver {
    readonly targets = new Set<Element>();
    constructor() {
      observers.push(this);
    }
    observe(target: Element): void {
      this.targets.add(target);
    }
    unobserve(target: Element): void {
      this.targets.delete(target);
    }
    disconnect(): void {
      this.targets.clear();
    }
  }
  vi.stubGlobal("IntersectionObserver", FakeObserver);
  try {
    const view = render(
      <Timeline {...M2_PROPS} messages={list(250)} members={byId([HUMAN, IMPL, REVIEWER])} />,
    );
    expect(observers[0]?.targets.size).toBe(PAGE_SIZE);
    fireEvent.click(view.getByRole("button", { name: /Show older messages/ }));
    expect(observers[0]?.targets.size).toBe(250);
  } finally {
    vi.unstubAllGlobals();
  }
});
