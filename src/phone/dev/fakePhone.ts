// The fake phone Rust of the phone build in a browser (docs/design-phone.md,
// section 21.2; phone issue 4.1). `pnpm dev:phone` answers the commands of the
// phone itself (`phone_state`, the lock, pairing, "This phone") from here,
// with invented data. Each name here is invented.
//
// The query `?phone=<scene>` of the page chooses the first state, for a look
// at each screen: `locked`, `key` (the key cannot be read), `none` (no
// computer; "Pair a computer" leads to the pairing screens), `connecting`,
// `unreachable` (a computer that does not answer), `offline` (a link that
// stopped before the first connection: "No connection"), `lost` (the app,
// then the line of a link that stopped), `notices`. With no query the app is
// open and connected.

import type { LinkState } from "../../bindings/LinkState";
import type { ComputerView, PhoneSettings, PhoneView } from "../shell/types";

/** The computer of the fake phone (invented). */
export const FAKE_COMPUTER: ComputerView = {
  key: "a1".repeat(32),
  called: "Studio desk",
  computerName: "Studio desk",
  name: null,
  shortKey: "a1a1a1a1",
  pairedAt: 1_767_000_000_000,
  lastSeen: 1_767_000_500_000,
  open: true,
};

const SECOND_COMPUTER: ComputerView = {
  key: "b2".repeat(32),
  called: "Attic tower",
  computerName: "Attic tower",
  name: null,
  shortKey: "b2b2b2b2",
  pairedAt: 1_767_000_100_000,
  lastSeen: null,
  open: false,
};

/** The text of `notices::LIMIT` of the phone Rust. */
const NOTICE_LIMIT =
  "You get notifications only while the app runs. iPhone stops the app a short time after you leave it. Android can stop it too.";

const SETTINGS: PhoneSettings = {
  lock: true,
  showNames: false,
  notices: { approval: true, agentError: true, guardrail: true, quiet: true, apiKeyRoute: true },
  name: "Test phone",
};

export type FakeEmit = (event: string, payload: unknown) => void;

/** The fake phone Rust, with one state for each scene. */
export function createFakePhone(scene: string, emit: FakeEmit) {
  let locked = scene === "locked";
  let settings: PhoneSettings = { ...SETTINGS };
  let computers: ComputerView[] = scene === "none" ? [] : [FAKE_COMPUTER, SECOND_COMPUTER];
  let open: string | null = scene === "none" ? null : FAKE_COMPUTER.key;
  let link: LinkState | null = linkOf(scene);
  let noticesSent = false;
  let lostSent = false;

  function sendNotices(): void {
    emit("phone://notice", {
      kind: "removed",
      roomName: "Studio desk",
      memberName: "Old phone",
      count: 1,
    });
    emit("phone://notice", {
      kind: "removal_pending",
      roomName: "Studio desk",
      memberName: null,
      count: 1,
    });
    emit("phone://restarted", null);
  }

  function linkOf(name: string): LinkState | null {
    switch (name) {
      case "connecting":
        return { kind: "connecting" };
      case "unreachable":
        return { kind: "retrying", reason: { kind: "unreachable" }, nextTryAt: 0 };
      case "offline":
        return { kind: "stopped", reason: { kind: "remote_off" } };
      default:
        return { kind: "connected", relayed: true };
    }
  }

  function view(): PhoneView {
    const base: PhoneView = {
      locked,
      deviceLock: "set",
      mockComputer: true,
      canScan: false,
      shortKey: null,
      version: "1.2.3",
      keyProblem: null,
      listProblem: null,
      settingsProblem: null,
      computers: [],
      open: null,
      link: null,
      pairing: null,
      settings: null,
      noticeLimit: NOTICE_LIMIT,
    };
    if (locked) return base;
    return {
      ...base,
      keyProblem:
        scene === "key"
          ? "The key of this phone cannot be read, for example after a restore from a backup. Start again on this phone, then pair each computer again."
          : null,
      shortKey: "e5e5e5e5",
      computers: computers.map((computer) => ({ ...computer, open: computer.key === open })),
      open,
      link: open === null ? null : link,
      settings,
    };
  }

  const answers: Record<string, (args: Record<string, unknown>) => unknown> = {
    phone_state: () => {
      // The shell listens before its first read: the notices of the scene
      // come after that read.
      if (scene === "notices" && !noticesSent) {
        noticesSent = true;
        queueMicrotask(sendNotices);
      }
      // The app shows first; then the link stops, so the line shows over it.
      if (scene === "lost" && !lostSent) {
        lostSent = true;
        setTimeout(() => {
          link = { kind: "stopped", reason: { kind: "remote_off" } };
          emit("phone://link", link);
        }, 500);
      }
      return view();
    },
    phone_unlock: () => {
      locked = false;
      queueMicrotask(() => emit("phone://unlocked", null));
      return true;
    },
    phone_lock: () => {
      locked = true;
      queueMicrotask(() => emit("phone://locked", null));
      return null;
    },
    phone_set_lock: (args) => {
      settings = { ...settings, lock: args.on === true };
      return settings;
    },
    phone_settings_set: (args) => {
      settings = { ...settings, ...(args.patch as Partial<PhoneSettings>) };
      return settings;
    },
    phone_log: () => ["phone: start", "phone: the device key is ready"],
    phone_third_party_notices: () =>
      "Third-party notices of AI Chatrooms phone app 0.0.0 (Rust target fake)\n\nThe fake core has no notices file.",
    phone_open: (args) => {
      open = String(args.computer);
      link = { kind: "connected", relayed: true };
      return null;
    },
    phone_retry: () => null,
    phone_pair_begin: () => ({ digits: "482915", computerName: "Studio desk" }),
    // The fake computer never answers, so the six digits stay.
    phone_pair_finish: () => new Promise(() => undefined),
    phone_pair_cancel: () => null,
    phone_remove_computer: (args) => {
      computers = computers.filter((computer) => computer.key !== args.computer);
      if (open === args.computer) open = null;
      queueMicrotask(() => emit("phone://computers", null));
      return { toldTheComputer: false };
    },
    phone_remove_phone: () => null,
    phone_interest: () => null,
    phone_turn_off: () => null,
    phone_start_again: () => {
      locked = false;
      computers = [];
      open = null;
      settings = { ...SETTINGS };
      return null;
    },
  };

  return {
    knows: (command: string) => answers[command] !== undefined,
    call: (command: string, args: Record<string, unknown>): unknown => answers[command]?.(args),
  };
}
