// A fake phone Rust for the tests of the phone shell (phone issue 4.1). Each
// command records its call and answers from a queue of the test, or with a
// default. Each name and key here is invented.

import { vi } from "vitest";
import type { LinkState } from "../../bindings/LinkState";
import type { UnlistenFn } from "../../core/transport";
import { LOCKED_TEXT } from "../core/lockedAnswer";
import type { PhoneApi } from "./phoneApi";
import type { ComputerView, PhoneSettings, PhoneView } from "./types";

export const COMPUTER: ComputerView = {
  key: "c1".repeat(32),
  called: "Desk one",
  computerName: "Desk one",
  name: null,
  shortKey: "c1c1c1c1",
  pairedAt: 1,
  lastSeen: 2,
  open: true,
};

export const OTHER_COMPUTER: ComputerView = {
  key: "d2".repeat(32),
  called: "Desk two",
  computerName: "Desk two",
  name: null,
  shortKey: "d2d2d2d2",
  pairedAt: 1,
  lastSeen: null,
  open: false,
};

export const NOTICE_LIMIT_TEXT =
  "You get notifications only while the app runs. iPhone stops the app a short time after you leave it. Android can stop it too.";

/** The answer of `phone_third_party_notices`: a long text, so that a test sees that it comes whole. */
export const NOTICES_TEXT = `Third-party notices of AI Chatrooms phone app 1.2.3 (Rust target aarch64-linux-android)\n\n${"tokio 1.0.0\n  Licence: MIT\n".repeat(400)}The last line of the notices.`;

export const SETTINGS: PhoneSettings = {
  lock: true,
  showNames: false,
  notices: { approval: true, agentError: true, guardrail: true, quiet: true, apiKeyRoute: true },
  name: "Test phone",
};

/** The short key of the phone of the tests. */
export const OWN_SHORT_KEY = "e5e5e5e5";

export const CONNECTED: LinkState = { kind: "connected", relayed: false };

/** A view of an open, connected computer. */
export function openView(change: Partial<PhoneView> = {}): PhoneView {
  return {
    locked: false,
    deviceLock: "set",
    mockComputer: false,
    canScan: false,
    shortKey: OWN_SHORT_KEY,
    version: "1.2.3",
    keyProblem: null,
    listProblem: null,
    settingsProblem: null,
    computers: [COMPUTER, OTHER_COMPUTER],
    open: COMPUTER.key,
    link: CONNECTED,
    pairing: null,
    settings: SETTINGS,
    noticeLimit: NOTICE_LIMIT_TEXT,
    ...change,
  };
}

/** The view of a locked app, as `Phone::locked_view` gives it. */
export function lockedView(): PhoneView {
  return openView({
    locked: true,
    shortKey: null,
    computers: [],
    open: null,
    link: null,
    settings: null,
  });
}

/** A promise that the test ends. */
export type Pending<T> = {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason: unknown) => void;
};

export function pending<T>(): Pending<T> {
  let resolve: (value: T) => void = () => undefined;
  let reject: (reason: unknown) => void = () => undefined;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

export type FakePhone = ReturnType<typeof fakePhoneApi>;

/**
 * The fake. `view` is the answer of `phone_state`; `order` lists each call
 * and each new listener in their order, for the rule "the listeners first".
 */
export function fakePhoneApi(first: PhoneView = openView()) {
  let view = first;
  const order: string[] = [];
  const listeners = new Map<string, Set<(payload: unknown) => void>>();
  const lockedListeners = new Set<() => void>();
  const answer =
    <T>(name: string, value: () => T) =>
    (): Promise<T> => {
      order.push(name);
      return Promise.resolve(value());
    };
  /** A mock with the exact type of the command, so that a test can queue each answer. */
  const fn = <K extends keyof PhoneApi>(impl: PhoneApi[K]) => vi.fn<PhoneApi[K]>(impl);
  const api = {
    state: fn<"state">(() => {
      order.push("state");
      return Promise.resolve(view);
    }),
    unlock: fn<"unlock">(answer("unlock", () => true)),
    lock: fn<"lock">(answer("lock", () => undefined)),
    setLock: fn<"setLock">((on: boolean) => {
      order.push("setLock");
      return Promise.resolve({ ...SETTINGS, lock: on });
    }),
    setSettings: fn<"setSettings">(answer("setSettings", () => SETTINGS)),
    log: fn<"log">(answer("log", () => ["line one", "line two"])),
    thirdPartyNotices: fn<"thirdPartyNotices">(answer("thirdPartyNotices", () => NOTICES_TEXT)),
    open: fn<"open">((_computer: string) => {
      order.push("open");
      return Promise.resolve();
    }),
    retry: fn<"retry">(answer("retry", () => undefined)),
    pairBegin: fn<"pairBegin">((_text: string) => {
      order.push("pairBegin");
      return Promise.resolve({ digits: "123456", computerName: "Desk three" });
    }),
    pairFinish: fn<"pairFinish">(answer("pairFinish", () => COMPUTER)),
    pairCancel: fn<"pairCancel">(answer("pairCancel", () => undefined)),
    scan: fn<"scan">(answer("scan", () => "aichatrooms-pair:fake")),
    removeComputer: fn<"removeComputer">((_computer: string) => {
      order.push("removeComputer");
      return Promise.resolve({ toldTheComputer: true });
    }),
    removePhone: fn<"removePhone">((_key: string, _name: string) => {
      order.push("removePhone");
      return Promise.resolve();
    }),
    // Not in `order`: the shell says the interest at each change of screen.
    // As the phone Rust, the fake refuses it while the view is locked.
    interest: fn<"interest">((_room: string | null, _name: string | null) =>
      view.locked
        ? Promise.reject({ kind: "unavailable", message: LOCKED_TEXT })
        : Promise.resolve(),
    ),
    turnOff: fn<"turnOff">(answer("turnOff", () => undefined)),
    startAgain: fn<"startAgain">(answer("startAgain", () => undefined)),
    appInfo: fn<"appInfo">(() => {
      order.push("appInfo");
      return Promise.resolve({ version: "1.2.3" } as Awaited<ReturnType<PhoneApi["appInfo"]>>);
    }),
    listen: fn<"listen">(
      (event: string, handler: (payload: unknown) => void): Promise<UnlistenFn> => {
        order.push(`listen ${event}`);
        let set = listeners.get(event);
        if (set === undefined) {
          set = new Set();
          listeners.set(event, set);
        }
        set.add(handler);
        return Promise.resolve(() => {
          set.delete(handler);
        });
      },
    ),
    onLockedAnswer: fn<"onLockedAnswer">((handler: () => void) => {
      lockedListeners.add(handler);
      return () => {
        lockedListeners.delete(handler);
      };
    }),
  } satisfies PhoneApi;
  return {
    api,
    order,
    setView(next: PhoneView) {
      view = next;
    },
    /** Sends an event of the phone Rust. */
    emit(event: string, payload: unknown = null) {
      for (const handler of [...(listeners.get(event) ?? [])]) handler(payload);
    },
    /** The answer "The app is locked" of some command. */
    lockedAnswer() {
      for (const handler of [...lockedListeners]) handler();
    },
    listenerCount: () => [...listeners.values()].reduce((sum, set) => sum + set.size, 0),
  };
}
