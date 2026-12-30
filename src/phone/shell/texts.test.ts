// The texts of the phone shell (phone issue 4.1): one sentence for each
// reason, one text for each notice kind, and each sentence of the design or
// of the phone Rust word for word.

import { describe, expect, test } from "vitest";
import type { Reason } from "../../bindings/Reason";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { LOCKED_TEXT } from "../core/lockedAnswer";
import { rustFile, rustString } from "./rustSource.testing";
import {
  NO_DEVICE_LOCK_TEXT,
  NOTICE_KINDS,
  newerPhoneAppExists,
  noticeText,
  OUTCOME_UNKNOWN_TEXT,
  PAIRING_STOPPED,
  reasonText,
  SENT_WHILE_LOCKED,
  STARTED_AGAIN,
  shownInApp,
  triesAgain,
} from "./texts";

const REASON_SOURCES = import.meta.glob("../../bindings/Reason.ts", {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

/** Each kind of `Reason` in the generated binding. */
function reasonKinds(): string[] {
  const source = Object.values(REASON_SOURCES).join("");
  return [...source.matchAll(/"kind": "([a-z_]+)"/g)].map((match) => match[1] ?? "");
}

/** A sample of each kind, with the fields that it needs. */
function sample(kind: string): Reason[] {
  switch (kind) {
    case "version":
      return [
        { kind: "version", side: "phone" },
        { kind: "version", side: "computer" },
      ];
    case "stopping":
      return [
        { kind: "stopping", update: false },
        { kind: "stopping", update: true },
      ];
    default:
      return [{ kind } as Reason];
  }
}

const GENERAL = "The phone cannot reach the computer now.";

/** The doc comments of `Reason` in `view.rs` as one line, for the quoted sentences of the design. */
function viewDocs(): string {
  return rustFile("src-tauri/remote/src/view.rs")
    .split("\n")
    .filter((line) => line.trim().startsWith("///"))
    .map((line) => line.trim().replace(/^\/\/\/\s?/, ""))
    .join(" ");
}

describe("the reasons", () => {
  test("each kind of the binding has its own sentence, never the general one", () => {
    const kinds = reasonKinds();
    expect(kinds.length).toBeGreaterThan(20);
    const texts = new Set<string>();
    for (const kind of kinds) {
      for (const reason of sample(kind)) {
        const text = reasonText(reason);
        expect(text, kind).not.toBe(GENERAL);
        expect(text.trim().length, kind).toBeGreaterThan(10);
        texts.add(text);
      }
    }
    // Two sentences more: each side of a version and each kind of a stop.
    expect(texts.size).toBe(kinds.length + 2);
  });

  test("a kind of a newer computer gets the general sentence, not an empty screen", () => {
    expect(reasonText({ kind: "a_later_kind" } as unknown as Reason)).toBe(GENERAL);
  });

  test("the sentences that the design quotes are word for word (design 7.3, 8.1, 9.5)", () => {
    const docs = viewDocs();
    for (const reason of [
      { kind: "not_paired" },
      { kind: "remote_off" },
      { kind: "stopping", update: false },
      { kind: "stopping", update: true },
      { kind: "unreachable" },
      { kind: "waits_for_password" },
      { kind: "code_used" },
    ] as Reason[]) {
      expect(docs, reason.kind).toContain(reasonText(reason));
    }
  });

  test("the version names the side to update, and no product name", () => {
    expect(reasonText({ kind: "version", side: "phone" })).toBe("Update the phone app.");
    expect(reasonText({ kind: "version", side: "computer" })).toBe(
      "Update the app on the computer.",
    );
  });

  test("the phone tries again by itself after a stop of the computer and a lost network", () => {
    expect(triesAgain({ kind: "stopping", update: true })).toBe(true);
    expect(triesAgain({ kind: "unreachable" })).toBe(true);
    expect(triesAgain({ kind: "offline" })).toBe(true);
    expect(triesAgain({ kind: "not_paired" })).toBe(false);
    expect(triesAgain({ kind: "remote_off" })).toBe(false);
  });
});

describe("the texts of the phone Rust", () => {
  test("the kinds and sentences are word for word", () => {
    expect(rustString("mobile/src-tauri/src/phone.rs", "SENT_WHILE_LOCKED")).toBe(
      SENT_WHILE_LOCKED,
    );
    expect(rustString("mobile/src-tauri/src/phone.rs", "STARTED_AGAIN")).toBe(STARTED_AGAIN);
    expect(rustString("mobile/src-tauri/src/phone.rs", "PAIRING_STOPPED")).toBe(PAIRING_STOPPED);
    expect(rustString("mobile/src-tauri/src/device.rs", "NO_DEVICE_LOCK")).toBe(
      NO_DEVICE_LOCK_TEXT,
    );
    expect(rustString("mobile/src-tauri/src/lock.rs", "LOCKED")).toBe(LOCKED_TEXT);
    expect(rustString("src-tauri/remote/src/client.rs", "OUTCOME_UNKNOWN")).toBe(
      OUTCOME_UNKNOWN_TEXT,
    );
  });

  // PR #600 and PR #608: the refusals of the computer reach the user as the
  // computer wrote them. The UI changes no word.
  test.each([
    ["src-tauri/src/remote/bridge.rs", "TOO_MANY_CHANGES"],
    ["src-tauri/src/remote/bridge.rs", "CALLS_TOO_LARGE"],
    ["src-tauri/src/hub/mod.rs", "UPDATE_HOLD_TEXT"],
    ["src-tauri/remote/src/client.rs", "OUTCOME_UNKNOWN"],
    ["mobile/src-tauri/src/phone.rs", "STARTED_AGAIN_TEXT"],
    ["mobile/src-tauri/src/phone.rs", "PAIRING_STOPPED_TEXT"],
    ["mobile/src-tauri/src/phone.rs", "LOCKED_AFTER_CHANGE"],
    ["mobile/src-tauri/src/phone.rs", "COMPUTER_CHANGED"],
    ["mobile/src-tauri/src/proof.rs", "NO_TEXT"],
  ])("%s %s shows as it is", (path, name) => {
    const message = rustString(path, name);
    expect(message.length).toBeGreaterThan(20);
    expect(errorText(toCoreError({ kind: "unavailable", message }))).toBe(message);
  });
});

describe("the notices", () => {
  test("the kinds are the ones of the computer and of the phone Rust", () => {
    const state = rustFile("src-tauri/src/state.rs");
    const desktop = [
      ...(/fn notice_kind_text[\s\S]*?\n}/.exec(state)?.[0] ?? "").matchAll(/=> "([a-z_]+)"/g),
    ].map((match) => match[1]);
    expect(desktop).toHaveLength(5);
    const phones = [
      ...rustFile("src-tauri/src/remote/phones.rs").matchAll(
        /pub const [A-Z_]+_NOTICE: &str = "([a-z_]+)";/g,
      ),
    ].map((match) => match[1]);
    expect(phones).toHaveLength(5);
    const phone = [
      rustString("mobile/src-tauri/src/notices.rs", "NEW_PHONE"),
      rustString("mobile/src-tauri/src/notices.rs", "NOT_SAVED"),
    ];
    expect([...NOTICE_KINDS].sort()).toEqual(
      [...new Set([...desktop, ...phones, ...phone])].sort(),
    );
  });

  test("each kind has its own text, with the names in quotes", () => {
    const texts = new Set<string>();
    for (const kind of NOTICE_KINDS) {
      const text = noticeText({
        kind,
        roomId: null,
        roomName: "Desk",
        memberName: "Pixel",
        count: 1,
      });
      expect(text, kind).not.toBe("Something on your computer needs your attention.");
      texts.add(text);
    }
    expect(texts.size).toBe(NOTICE_KINDS.length);
    expect(
      noticeText({
        kind: "removed",
        roomId: "r1",
        roomName: "Desk",
        memberName: "Pixel",
        count: 1,
      }),
    ).toBe('The phone "Pixel" was removed.');
  });

  test("a kind of a newer computer gets a general text", () => {
    expect(
      noticeText({ kind: "a_later_kind", roomId: null, roomName: "", memberName: null, count: 1 }),
    ).toBe("Something on your computer needs your attention.");
  });

  test("the box of the app holds only the notices that the app does not show itself", () => {
    for (const kind of ["approval", "agent_error", "guardrail", "quiet", "api_key_route"]) {
      expect(shownInApp(kind), kind).toBe(false);
    }
    for (const kind of ["new_phone", "not_saved", "not_removed", "removed", "removal_pending"]) {
      expect(shownInApp(kind), kind).toBe(true);
    }
    expect(shownInApp("a_later_kind")).toBe(true);
  });
});

describe("a newer phone app (design 7.5)", () => {
  test.each([
    ["1.2.3", "1.2.4", true],
    ["1.2.3", "1.2.3", false],
    ["1.2.4", "1.2.3", false],
    ["1.2.3", "1.3.0", false],
    ["1.2.3", "2.2.9", false],
    ["1.2.3-rc.1", "1.2.4", true],
    ["x", "1.2.4", false],
  ])("phone %s, computer %s: %s", (phone, computer, expected) => {
    expect(newerPhoneAppExists(phone, computer)).toBe(expected);
  });
});
