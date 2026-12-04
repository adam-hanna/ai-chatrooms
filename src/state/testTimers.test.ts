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

test("a mocked system time with real timers also counts", () => {
  vi.setSystemTime(new Date(2000, 0, 1));
  expect(() => checkFakeTimers()).toThrow(/left fake timers on/);
  expect(vi.getMockedSystemTime()).toBeNull();
  expect(new Date().getFullYear()).not.toBe(2000);
});

// The setup file (src/testSetup.ts) runs the check after each test. These two
// tests fail when its hook does nothing, runs before the test, or hides the
// error (review round 2 of PR #135, P2-2).
test.fails("a test that leaves fake timers on fails (src/testSetup.ts)", () => {
  vi.useFakeTimers();
});

test("the next test has real timers", () => {
  expect(vi.isFakeTimers()).toBe(false);
});
