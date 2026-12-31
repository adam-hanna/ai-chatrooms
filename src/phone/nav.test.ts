// The back stack of the phone form (docs/design-phone.md, section 14.1).

import { describe, expect, test, vi } from "vitest";
import { createBackStack, type HistoryLike, type PopTarget } from "./nav";

/** A history with only a count of entries, and a window that sends `popstate`. */
function fakeEnv() {
  let entries = 0;
  const listeners = new Set<() => void>();
  const history: HistoryLike = {
    pushState: vi.fn(() => {
      entries += 1;
    }),
    go: vi.fn((delta?: number) => {
      entries += delta ?? 0;
      // A browser sends `popstate` later, after the step.
      queueMicrotask(() => {
        for (const listener of listeners) listener();
      });
    }),
  };
  const target: PopTarget = {
    addEventListener: ((_name: string, listener: () => void) => {
      listeners.add(listener);
    }) as PopTarget["addEventListener"],
    removeEventListener: ((_name: string, listener: () => void) => {
      listeners.delete(listener);
    }) as PopTarget["removeEventListener"],
  };
  /** The back gesture of the phone: one step back in the history. */
  function gesture(): void {
    entries -= 1;
    for (const listener of listeners) listener();
  }
  return { history, target, gesture, entries: () => entries, listeners };
}

const tick = () => new Promise<void>((resolve) => queueMicrotask(resolve));

describe("the back stack", () => {
  test("each layer has one history entry, and the gesture closes the top layer", () => {
    const env = fakeEnv();
    const stack = createBackStack(env);
    stack.start();
    const room = vi.fn(() => true);
    const dialog = vi.fn(() => true);
    stack.push(room);
    stack.push(dialog);
    expect(env.entries()).toBe(2);
    env.gesture();
    expect(dialog).toHaveBeenCalledOnce();
    expect(room).not.toHaveBeenCalled();
    expect(stack.depth()).toBe(1);
    env.gesture();
    expect(room).toHaveBeenCalledOnce();
    expect(stack.depth()).toBe(0);
    expect(env.entries()).toBe(0);
  });

  test("a layer that the UI closes removes its entry, and its popstate closes nothing", async () => {
    const env = fakeEnv();
    const stack = createBackStack(env);
    stack.start();
    const room = vi.fn(() => true);
    stack.push(room);
    const remove = stack.push(() => true);
    remove();
    // A second call does nothing.
    remove();
    await tick();
    await tick();
    expect(env.history.go).toHaveBeenCalledWith(-1);
    expect(env.entries()).toBe(1);
    expect(room).not.toHaveBeenCalled();
    expect(stack.depth()).toBe(1);
  });

  test("many removals in one task give one step back", async () => {
    const env = fakeEnv();
    const stack = createBackStack(env);
    stack.start();
    const removers = [stack.push(() => true), stack.push(() => true), stack.push(() => true)];
    for (const remove of removers) remove();
    await tick();
    await tick();
    expect(env.history.go).toHaveBeenCalledOnce();
    expect(env.history.go).toHaveBeenCalledWith(-3);
    expect(env.entries()).toBe(0);
  });

  test("a busy layer stays open and gets its entry back", () => {
    const env = fakeEnv();
    const stack = createBackStack(env);
    stack.start();
    const busy = vi.fn(() => false);
    stack.push(busy);
    env.gesture();
    expect(busy).toHaveBeenCalledOnce();
    expect(stack.depth()).toBe(1);
    expect(env.entries()).toBe(1);
  });

  test("back() closes the top layer as the gesture does, and gives false with no layer", async () => {
    const env = fakeEnv();
    const stack = createBackStack(env);
    stack.start();
    expect(stack.back()).toBe(false);
    const close = vi.fn(() => true);
    stack.push(close);
    expect(stack.back()).toBe(true);
    expect(close).toHaveBeenCalledOnce();
    await tick();
    await tick();
    expect(env.entries()).toBe(0);
  });

  test("the close function of a layer can remove the layer itself (a React unmount)", async () => {
    const env = fakeEnv();
    const stack = createBackStack(env);
    stack.start();
    let remove: () => void = () => undefined;
    remove = stack.push(() => {
      remove();
      return true;
    });
    env.gesture();
    await tick();
    expect(env.history.go).not.toHaveBeenCalled();
    expect(env.entries()).toBe(0);
  });

  test("start() returns the stop, and a stack with no history keeps only the layers", () => {
    const env = fakeEnv();
    const stack = createBackStack(env);
    const stop = stack.start();
    expect(env.listeners.size).toBe(1);
    stop();
    expect(env.listeners.size).toBe(0);
    const plain = createBackStack(null);
    const close = vi.fn(() => true);
    plain.push(close);
    expect(plain.back()).toBe(true);
    expect(close).toHaveBeenCalledOnce();
  });

  // Phone issue 4.1: after a reload, the history keeps the entries of the
  // page before, and the new stack has no layer for them.
  test("after a reload, a gesture on an old entry steps on back, and never traps the user", async () => {
    const env = fakeEnv();
    let state: unknown = { aichatroomsBack: true };
    const history: HistoryLike = {
      pushState: env.history.pushState,
      go: env.history.go,
      get state() {
        return state;
      },
    };
    const stack = createBackStack({ history, target: env.target });
    stack.start();
    // Two old entries of the page before the reload.
    env.gesture();
    expect(history.go).toHaveBeenCalledWith(-1);
    await tick();
    // The first entry of the page: no more step.
    state = null;
    vi.mocked(history.go).mockClear();
    env.gesture();
    expect(history.go).not.toHaveBeenCalled();
    expect(stack.depth()).toBe(0);
  });

  test("with a layer, a gesture closes the layer as before, also on an old entry", () => {
    const env = fakeEnv();
    const history: HistoryLike = {
      pushState: env.history.pushState,
      go: env.history.go,
      state: { aichatroomsBack: true },
    };
    const stack = createBackStack({ history, target: env.target });
    stack.start();
    const layer = vi.fn(() => true);
    stack.push(layer);
    env.gesture();
    expect(layer).toHaveBeenCalledOnce();
    expect(history.go).not.toHaveBeenCalled();
  });
});
