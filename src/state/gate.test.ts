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
