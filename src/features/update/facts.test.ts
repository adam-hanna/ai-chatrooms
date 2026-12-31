// The facts of the dialog "Update" (docs/design-updater.md, sections 7.6 and
// 9.2): the state of remote access comes from the core (phone issue 2.2).

import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, renderHook } from "@testing-library/react";
import { describe, expect, test, vi } from "vitest";
import type { RemoteAccessView } from "../../bindings/RemoteAccessView";
import type { RemoteState } from "../../bindings/RemoteState";
import { CoreError } from "../../core/errors";
import { EVENTS } from "../../core/events";
import { UPDATE_STATUS } from "../../state/fakeCore";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import {
  currentFacts,
  type RemoteSource,
  readsRemoteAgain,
  remoteChangeOf,
  remoteOnOf,
  remoteSource,
  useRemoteState,
} from "./facts";

failOnConsoleErrors();

function viewOf(state: RemoteState): RemoteAccessView {
  return {
    state,
    checked: true,
    systemWarning: null,
    startAtLogin: false,
    startAtLoginUnknown: false,
    stayAwake: "while_agents_work",
    ownRelay: null,
    phones: [],
    pairing: null,
  };
}

function fakeSource(first: RemoteState) {
  let current = viewOf(first);
  const listeners = new Set<(view?: RemoteAccessView) => void>();
  const source = {
    read: vi.fn(() => Promise.resolve(current)),
    listen: vi.fn((changed: (view?: RemoteAccessView) => void) => {
      listeners.add(changed);
      return Promise.resolve(() => {
        listeners.delete(changed);
      });
    }),
  } satisfies RemoteSource;
  return {
    source,
    listeners,
    /** A `core://resync`: the hook reads again. */
    async emit(state: RemoteState) {
      current = viewOf(state);
      await act(async () => {
        for (const listener of listeners) listener();
      });
    },
    /** A `remote://changed` with its view. */
    async changed(state: RemoteState) {
      current = viewOf(state);
      await act(async () => {
        for (const listener of listeners) listener(viewOf(state));
      });
    },
  };
}

describe("remoteOnOf", () => {
  test("on and starting count as on; off and failed do not", () => {
    expect(remoteOnOf(viewOf({ kind: "on" }))).toBe(true);
    expect(remoteOnOf(viewOf({ kind: "starting" }))).toBe(true);
    expect(remoteOnOf(viewOf({ kind: "off" }))).toBe(false);
    expect(remoteOnOf(viewOf({ kind: "failed", reason: { kind: "no_relay" } }))).toBe(false);
    expect(remoteOnOf(null)).toBe(false);
  });

  test("the state is read again at core://resync only; remote://changed holds the view", () => {
    expect(readsRemoteAgain(EVENTS.coreResync)).toBe(true);
    expect(readsRemoteAgain(EVENTS.remoteChanged)).toBe(false);
    const others = Object.values(EVENTS).filter((name) => name !== EVENTS.coreResync);
    expect(others.length).toBeGreaterThan(0);
    for (const name of others) expect(readsRemoteAgain(name)).toBe(false);
  });

  test("remoteChangeOf: the view of remote://changed, a read at core://resync", () => {
    const view = viewOf({ kind: "on" });
    expect(remoteChangeOf({ name: EVENTS.remoteChanged, payload: view })).toBe(view);
    expect(remoteChangeOf({ name: EVENTS.coreResync, payload: {} as never })).toBe("read");
    expect(remoteChangeOf({ name: EVENTS.roomDeleted, payload: {} as never })).toBeNull();
  });

  test("remoteSource passes the view of remote://changed, and asks for a read at core://resync", async () => {
    mockIPC(() => null, { shouldMockEvents: true });
    try {
      const calls: (RemoteAccessView | undefined)[] = [];
      const stop = await remoteSource.listen((view) => calls.push(view));
      const view = viewOf({ kind: "starting" });
      await emit(EVENTS.remoteChanged, view);
      await emit(EVENTS.coreResync, {});
      await emit(EVENTS.roomDeleted, {});
      expect(calls).toEqual([view, undefined]);
      stop();
    } finally {
      clearMocks();
    }
  });

  test("currentFacts passes the state on", () => {
    expect(currentFacts(null, "App", "on").remote).toBe("on");
    expect(currentFacts(null, "App", "off").remote).toBe("off");
    expect(currentFacts(null, "App").remote).toBe("unknown");
  });

  test("currentFacts takes the ad-hoc signature from the core (issue #604)", () => {
    expect(currentFacts({ ...UPDATE_STATUS, adHocSignature: true }, "App").adHocSignature).toBe(
      true,
    );
    expect(currentFacts({ ...UPDATE_STATUS, adHocSignature: false }, "App").adHocSignature).toBe(
      false,
    );
    // Absent (not macOS, or not known): the general sentence of the row.
    expect(currentFacts(UPDATE_STATUS, "App").adHocSignature).toBe(false);
    expect(currentFacts(null, "App").adHocSignature).toBe(false);
  });
});

describe("useRemoteState", () => {
  test("reads the core, and follows remote://changed", async () => {
    const fake = fakeSource({ kind: "on" });
    const { result } = renderHook(() => useRemoteState(true, fake.source));
    expect(result.current).toBe("unknown");
    await act(async () => undefined);
    expect(result.current).toBe("on");
    await fake.emit({ kind: "off" });
    expect(result.current).toBe("off");
    await fake.emit({ kind: "starting" });
    expect(result.current).toBe("on");
    await fake.emit({ kind: "failed", reason: { kind: "no_relay" } });
    expect(result.current).toBe("off");
  });

  test("a window that cannot run the command reads nothing and says unknown", async () => {
    const fake = fakeSource({ kind: "off" });
    const { result } = renderHook(() => useRemoteState(false, fake.source));
    await act(async () => undefined);
    expect(result.current).toBe("unknown");
    expect(fake.source.read).not.toHaveBeenCalled();
  });

  test("a failed first read says unknown, and the next answer gives the state", async () => {
    const fake = fakeSource({ kind: "off" });
    fake.source.read.mockRejectedValueOnce(new CoreError("internal", "no answer"));
    const { result } = renderHook(() => useRemoteState(true, fake.source));
    await act(async () => undefined);
    expect(result.current).toBe("unknown");
    await fake.emit({ kind: "off" });
    expect(result.current).toBe("off");
  });

  test("a later failed read keeps the last value, on and off (issue #598)", async () => {
    for (const [first, known] of [
      [{ kind: "on" }, "on"],
      [{ kind: "off" }, "off"],
    ] as const) {
      const fake = fakeSource(first);
      const { result, unmount } = renderHook(() => useRemoteState(true, fake.source));
      await act(async () => undefined);
      expect(result.current).toBe(known);
      fake.source.read.mockRejectedValueOnce(new CoreError("internal", "no answer"));
      await fake.emit(known === "on" ? { kind: "off" } : { kind: "on" });
      expect(fake.source.read).toHaveBeenCalledTimes(2);
      expect(result.current).toBe(known);
      unmount();
    }
  });

  test("only the newest read counts", async () => {
    const fake = fakeSource({ kind: "on" });
    const { result } = renderHook(() => useRemoteState(true, fake.source));
    await act(async () => undefined);
    const late = deferred<RemoteAccessView>();
    fake.source.read.mockImplementationOnce(() => late.promise);
    await fake.emit({ kind: "off" });
    await fake.emit({ kind: "off" });
    expect(result.current).toBe("off");
    await act(async () => late.resolve(viewOf({ kind: "on" })));
    expect(result.current).toBe("off");
  });

  test("remote://changed gives the view of its payload with no read (review of PR #627)", async () => {
    const fake = fakeSource({ kind: "off" });
    const { result } = renderHook(() => useRemoteState(true, fake.source));
    await act(async () => undefined);
    expect(result.current).toBe("off");
    // A "Turn on": the read would fail, but the event holds the view.
    fake.source.read.mockRejectedValue(new CoreError("internal", "no answer"));
    await fake.changed({ kind: "starting" });
    expect(result.current).toBe("on");
    expect(fake.source.read).toHaveBeenCalledTimes(1);
    // A read that started before the event and ends after it changes nothing.
    fake.source.read.mockReset();
    const late = deferred<RemoteAccessView>();
    fake.source.read.mockImplementationOnce(() => late.promise);
    await fake.emit({ kind: "on" });
    await fake.changed({ kind: "off" });
    await act(async () => late.resolve(viewOf({ kind: "on" })));
    expect(result.current).toBe("off");
  });

  test("the first read starts only when the listen call ends (the rule of events.rs)", async () => {
    for (const listenFails of [false, true]) {
      const fake = fakeSource({ kind: "on" });
      const listening = deferred<() => void>();
      fake.source.listen.mockImplementationOnce(() => listening.promise);
      const { result, unmount } = renderHook(() => useRemoteState(true, fake.source));
      await act(async () => undefined);
      expect(fake.source.listen).toHaveBeenCalledTimes(1);
      expect(fake.source.read).not.toHaveBeenCalled();
      await act(async () => {
        if (listenFails) listening.reject(new CoreError("internal", "no events"));
        else listening.resolve(() => undefined);
      });
      expect(fake.source.read).toHaveBeenCalledTimes(1);
      expect(result.current).toBe("on");
      unmount();
    }
  });

  test("the end stops listening", async () => {
    const fake = fakeSource({ kind: "off" });
    const { unmount } = renderHook(() => useRemoteState(true, fake.source));
    await act(async () => undefined);
    expect(fake.listeners.size).toBe(1);
    unmount();
    expect(fake.listeners.size).toBe(0);
  });
});
