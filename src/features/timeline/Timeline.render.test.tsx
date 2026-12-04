// The render cost of the timeline. The Markdown of a body is the costly part,
// so this file replaces the Markdown component with one that counts its
// renders. A new message, or a change of a member, must render only the rows
// that change.

import { cleanup, render } from "@testing-library/react";
import type { JSX } from "react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageView } from "../../bindings/MessageView";
import { HUMAN, member, message } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { PAGE_SIZE, Timeline } from "./Timeline";

const counter = vi.hoisted(() => ({ renders: [] as string[] }));

vi.mock("../markdown/Markdown", () => ({
  Markdown: function CountingMarkdown(props: { body: string }): JSX.Element {
    counter.renders.push(props.body);
    return <p>{props.body}</p>;
  },
}));

failOnConsoleErrors();

beforeEach(() => {
  counter.renders = [];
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
  render(<Timeline messages={list(5000)} members={byId([HUMAN, IMPL, REVIEWER])} />);
  expect(counter.renders).toHaveLength(PAGE_SIZE);
});

test("a new message renders one body", () => {
  const members = byId([HUMAN, IMPL, REVIEWER]);
  const messages = list(50);
  const view = render(<Timeline messages={messages} members={members} />);
  counter.renders = [];
  view.rerender(
    <Timeline messages={[...messages, message(51, { from: IMPL.id })]} members={members} />,
  );
  expect(counter.renders).toEqual(["message 51"]);
});

test("a change of the state of a member renders no body", () => {
  const messages = list(50);
  const view = render(<Timeline messages={messages} members={byId([HUMAN, IMPL, REVIEWER])} />);
  counter.renders = [];
  const busy = { ...IMPL, state: "running" as const, pendingDeliveries: 3 };
  view.rerender(<Timeline messages={messages} members={byId([HUMAN, busy, REVIEWER])} />);
  expect(counter.renders).toEqual([]);
});

test("a read of the same messages again (new objects) renders no body", () => {
  const members = byId([HUMAN, IMPL, REVIEWER]);
  const messages = list(50);
  const view = render(<Timeline messages={messages} members={members} />);
  counter.renders = [];
  view.rerender(<Timeline messages={messages.map((item) => ({ ...item }))} members={members} />);
  expect(counter.renders).toEqual([]);
});

test("a failed delivery renders the row of that message only", () => {
  const members = byId([HUMAN, IMPL, REVIEWER]);
  const messages = list(50);
  const view = render(<Timeline messages={messages} members={members} />);
  counter.renders = [];
  const next = messages.map((item) => (item.seq === 7 ? { ...item, failedFor: [HUMAN.id] } : item));
  view.rerender(<Timeline messages={next} members={members} />);
  // The double is not `memo`, so it shows each row that renders. The real
  // Markdown component is `memo` and does not parse the same body again.
  expect(counter.renders).toEqual(["message 7"]);
  expect(view.container.querySelector('[data-seq="7"] .timeline-failed')?.textContent).toBe(
    "not delivered to human",
  );
});
