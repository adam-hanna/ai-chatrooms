// Helpers for the DOM tests of the UI. The app does not import this file.
//
// The tests wait on no clock. The fake core answers with promises, so a change
// is complete when the promise callbacks have run. `settle` runs them inside
// `act`, so that React also runs each render and each effect (for example a
// move of the focus) before the test reads the DOM.

import { act, screen } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, type MockInstance, vi } from "vitest";
import { flushPromises } from "./testing";

/** Runs `change`, then each promise callback, render and effect that it causes, inside `act`. */
export async function settle(change?: () => unknown): Promise<void> {
  await act(async () => {
    await change?.();
    await flushPromises();
  });
}

/**
 * Chooses an option of a select as a browser does (issue #439). The browser
 * sends `input`, then runs the microtasks, where React renders, then sends
 * `change`. `fireEvent.change` sends only `change`, so it cannot show a
 * render between the two events.
 */
export async function chooseOption(select: HTMLSelectElement, value: string): Promise<void> {
  await settle(() => {
    select.value = value;
    if (select.value !== value) {
      throw new Error(`the select has no option "${value}"`);
    }
    select.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await settle(() => {
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

/** Settles, then runs the check. */
export async function settled(check: () => unknown): Promise<void> {
  await settle();
  check();
}

/** Settles, then gives `screen` for a `getBy` query. */
export async function settledScreen(): Promise<typeof screen> {
  await settle();
  return screen;
}

/**
 * Makes each `console.error` and `console.warn` fail the test, so that a React
 * warning (for example an update that is not wrapped in `act`) cannot pass
 * unseen. Also tells React that the tests use `act`, so that React gives
 * that warning. Call it once at the top of a DOM test file.
 */
export function failOnConsoleErrors(): void {
  let messages: string[] = [];
  let spies: MockInstance[] = [];
  beforeAll(() => {
    Reflect.set(globalThis, "IS_REACT_ACT_ENVIRONMENT", true);
  });
  beforeEach(() => {
    messages = [];
    const record = (...args: unknown[]) => {
      messages.push(args.map(String).join(" "));
    };
    spies = [
      vi.spyOn(console, "error").mockImplementation(record),
      vi.spyOn(console, "warn").mockImplementation(record),
    ];
  });
  afterEach(() => {
    for (const spy of spies) {
      spy.mockRestore();
    }
    expect(messages, "console.error or console.warn during the test").toEqual([]);
  });
}
