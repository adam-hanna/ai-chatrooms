// @vitest-environment node

import { expect, test, vi } from "vitest";
import { checkFakeTimers } from "./testTimers";

test("with fake timers on, it throws and turns them off", () => {
  vi.useFakeTimers();
  expect(() => checkFakeTimers()).toThrow(/left fake timers on/);
  expect(vi.isFakeTimers()).toBe(false);
});

test("with real timers, it does nothing", () => {
  expect(vi.isFakeTimers()).toBe(false);
  expect(() => checkFakeTimers()).not.toThrow();
  expect(vi.isFakeTimers()).toBe(false);
});

test("a fake Date alone also counts", () => {
  vi.useFakeTimers({ toFake: ["Date"] });
  expect(() => checkFakeTimers()).toThrow(/left fake timers on/);
  expect(vi.isFakeTimers()).toBe(false);
});
