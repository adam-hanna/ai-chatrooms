// @vitest-environment node

import { expect, test } from "vitest";
import { EventGate } from "./gate";

test("with no read, each event passes at once", () => {
  const gate = new EventGate<number>();
  expect(gate.pass(1)).toBe(true);
  expect(gate.reading).toBe(false);
});

test("during a read, the events are held and come back in order", () => {
  const gate = new EventGate<number>();
  gate.open();
  expect(gate.pass(1)).toBe(false);
  expect(gate.pass(2)).toBe(false);
  expect(gate.close()).toEqual([1, 2]);
  expect(gate.pass(3)).toBe(true);
});

test("with two reads, the events come back when the last read ends", () => {
  const gate = new EventGate<number>();
  gate.open();
  gate.open();
  gate.pass(1);
  expect(gate.close()).toEqual([]);
  gate.pass(2);
  expect(gate.reading).toBe(true);
  expect(gate.close()).toEqual([1, 2]);
  expect(gate.reading).toBe(false);
});

test("a close with no open does nothing", () => {
  const gate = new EventGate<number>();
  expect(gate.close()).toEqual([]);
  expect(gate.pass(1)).toBe(true);
});

test("mark gives the number of the next event, and drop removes only covered older events", () => {
  const gate = new EventGate<string>();
  gate.pass("a"); // 0, not held
  gate.open();
  gate.pass("b"); // 1
  const mark = gate.mark();
  expect(mark).toBe(2);
  gate.pass("c"); // 2
  gate.pass("keep-d"); // 3
  gate.drop(mark, (event) => !event.startsWith("keep"));
  expect(gate.closeWithIndex()).toEqual([
    { index: 2, event: "c" },
    { index: 3, event: "keep-d" },
  ]);
});

test("drop keeps an older event that the predicate does not cover", () => {
  const gate = new EventGate<string>();
  gate.open();
  gate.pass("activity");
  gate.pass("member");
  gate.drop(gate.mark(), (event) => event === "member");
  expect(gate.close()).toEqual(["activity"]);
});
