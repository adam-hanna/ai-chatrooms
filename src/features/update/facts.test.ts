// The facts of the dialog "Update" (docs/design-updater.md, sections 7.6 and
// 9.2): the state of remote access comes from the core (phone issue 2.2).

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
  remoteOnOf,
  useRemoteState,
} from "./facts";

failOnConsoleErrors();

function viewOf(state: RemoteState): RemoteAccessView {
  return {
    state,
    checked: true,
    systemWarning: null,
    startAtLogin: false,
    stayAwake: "while_agents_work",
    ownRelay: null,
    phones: [],
    pairing: null,
  };
}

function fakeSource(first: RemoteState) {
  let current = viewOf(first);
  const listeners = new Set<() => void>();
  const source = {
    read: vi.fn(() => Promise.resolve(current)),
    listen: vi.fn((changed: () => void) => {
      listeners.add(changed);
      return Promise.resolve(() => {
        listeners.delete(changed);
      });
    }),
  } satisfies RemoteSource;
  return {
    source,
    listeners,
    async emit(state: RemoteState) {
      current = viewOf(state);
      await act(async () => {
        for (const listener of listeners) listener();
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

  test("the state is read again at remote://changed and core://resync only", () => {
    expect(readsRemoteAgain(EVENTS.remoteChanged)).toBe(true);
    expect(readsRemoteAgain(EVENTS.coreResync)).toBe(true);
    const others = Object.values(EVENTS).filter(
      (name) => name !== EVENTS.remoteChanged && name !== EVENTS.coreResync,
    );
    expect(others.length).toBeGreaterThan(0);
    for (const name of others) expect(readsRemoteAgain(name)).toBe(false);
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

  test("a later failed read keeps the last value off too (issue #598)", async () => {
    const fake = fakeSource({ kind: "off" });
    const { result } = renderHook(() => useRemoteOn(true, fake.source));
    await act(async () => undefined);
    expect(result.current).toBe(false);
    fake.source.read.mockRejectedValueOnce(new CoreError("internal", "no answer"));
    await fake.emit({ kind: "on" });
    expect(fake.source.read).toHaveBeenCalledTimes(2);
    expect(result.current).toBe(false);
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
