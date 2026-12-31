// The hand-written types of the phone Rust (phone issue 4.1): each field name
// equals the Rust struct, so that a renamed field fails here and not on a
// phone.

import { describe, expect, test } from "vitest";
import { rustFields, rustFile } from "./rustSource.testing";
import type {
  ComputerView,
  DeviceLock,
  NoticeSwitches,
  PairingView,
  PhoneNotice,
  PhoneSettings,
  PhoneView,
  Removed,
  SettingsPatch,
} from "./types";
import { PHONE_EVENTS } from "./types";

/** A record with each key of `T`: the compiler checks that no key is missing or extra. */
function keys<T>(sample: { [K in keyof Required<T>]: true }): string[] {
  return Object.keys(sample).sort();
}

const PHONE = "mobile/src-tauri/src/phone.rs";
const SETTINGS = "mobile/src-tauri/src/settings.rs";

describe("the types of the phone Rust", () => {
  test.each([
    [
      PHONE,
      "PhoneView",
      keys<PhoneView>({
        locked: true,
        deviceLock: true,
        mockComputer: true,
        canScan: true,
        shortKey: true,
        version: true,
        keyProblem: true,
        listProblem: true,
        settingsProblem: true,
        computers: true,
        open: true,
        link: true,
        pairing: true,
        settings: true,
        noticeLimit: true,
      }),
    ],
    [
      PHONE,
      "ComputerView",
      keys<ComputerView>({
        key: true,
        called: true,
        computerName: true,
        name: true,
        shortKey: true,
        pairedAt: true,
        lastSeen: true,
        open: true,
      }),
    ],
    [PHONE, "PairingView", keys<PairingView>({ digits: true, computerName: true })],
    [PHONE, "Removed", keys<Removed>({ toldTheComputer: true })],
    [
      SETTINGS,
      "NoticeSwitches",
      keys<NoticeSwitches>({
        approval: true,
        agentError: true,
        guardrail: true,
        quiet: true,
        apiKeyRoute: true,
      }),
    ],
    [
      SETTINGS,
      "PhoneSettings",
      keys<PhoneSettings>({ lock: true, showNames: true, notices: true, name: true }),
    ],
    [SETTINGS, "Patch", keys<SettingsPatch>({ showNames: true, notices: true, name: true })],
    [
      "mobile/src-tauri/src/notices.rs",
      "Notice",
      keys<PhoneNotice>({
        kind: true,
        roomId: true,
        roomName: true,
        memberName: true,
        count: true,
      }),
    ],
  ])("%s %s", (path, name, fields) => {
    expect(rustFields(path, name).sort()).toEqual(fields);
  });

  test("DeviceLock has the variants of the Rust enum", () => {
    const source = rustFile("mobile/src-tauri/src/device.rs");
    const body = /pub enum DeviceLock \{([^}]*)\}/.exec(source)?.[1] ?? "";
    const variants = [...body.matchAll(/^\s*([A-Z][A-Za-z]*),/gm)].map((match) =>
      (match[1] ?? "").toLowerCase(),
    );
    const all: Record<DeviceLock, true> = { set: true, none: true, unknown: true };
    expect(variants.sort()).toEqual(Object.keys(all).sort());
  });

  test("each event name equals ui.rs", () => {
    const source = rustFile("mobile/src-tauri/src/ui.rs");
    const rust = [...source.matchAll(/pub const PHONE_[A-Z_]+: &str = "(phone:\/\/[a-z]+)";/g)].map(
      (match) => match[1],
    );
    expect(rust.sort()).toEqual(Object.values(PHONE_EVENTS).sort());
  });
});
