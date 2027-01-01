// The shell of the phone app (phone issue 4.1): each screen, each step and
// each reason, with a fake phone Rust. The acceptance: a test for each reason
// and each step, and no state shows an empty screen.

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { type JSX, useContext, useEffect, useState } from "react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { LinkState } from "../../bindings/LinkState";
import type { Reason } from "../../bindings/Reason";
import { EVENTS } from "../../core/events";
import { RoomInFrontContext } from "../../state/roomInFront";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  COMPUTER,
  CONNECTED,
  type FakePhone,
  fakePhoneApi,
  lockedView,
  OTHER_COMPUTER,
  openView,
  pending,
} from "./fakeApi.testing";
import { PhoneShell, lockedView as shellLockedView } from "./PhoneShell";
import {
  CHOOSE_ANOTHER,
  COMPUTERS_TITLE,
  LOCKED_TITLE,
  NO_COMPUTER_TEXT,
  NO_CONNECTION_TEXT,
  NOT_TOLD_TEXT,
  NOT_UNLOCKED,
  PAIR_BEGIN_BUSY,
  PAIR_DIGITS_TEXT,
  PAIR_STOPPING,
  PASSWORD_HINT,
  RESTARTED_TEXT,
  reasonText,
  START_AGAIN_BUSY,
  START_AGAIN_LABEL,
  START_AGAIN_QUESTION,
  STARTING_TEXT,
  UNLOCK_WAITING,
} from "./texts";
import { PHONE_EVENTS, type PhoneView } from "./types";

const clearParseCache = vi.hoisted(() => vi.fn());
vi.mock("../../features/markdown/runner", async (original) => {
  const real = await original<typeof import("../../features/markdown/runner")>();
  return { ...real, clearParseCache };
});

failOnConsoleErrors();

beforeEach(() => {
  clearParseCache.mockClear();
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

/** The app of the computer: a double with its own state, to see an unmount. */
function FakeApp(): JSX.Element {
  const [text, setText] = useState("");
  return (
    <main aria-label="The app">
      <h1>The rooms of the computer</h1>
      <label>
        Draft
        <input value={text} onChange={(event) => setText(event.target.value)} />
      </label>
    </main>
  );
}

async function show(phone: FakePhone): Promise<void> {
  render(<PhoneShell api={phone.api} renderApp={() => <FakeApp />} />);
  await settle();
}

function click(name: string | RegExp): Promise<void> {
  return settle(() => fireEvent.click(screen.getByRole("button", { name })));
}

function draft(): HTMLInputElement {
  return screen.getByLabelText("Draft") as HTMLInputElement;
}

/** Each event that the shell listens to: the phone events and the resync. */
const SHELL_EVENTS = [...Object.values(PHONE_EVENTS), EVENTS.coreResync];

/** The text of the box of the notices of the phone ("" with no box). */
function noticesText(): string {
  return document.querySelector(".phone-shell-notices")?.textContent ?? "";
}

/** No state shows an empty screen: the shell always has words. */
function expectWords(): void {
  const text = document.body.textContent ?? "";
  expect(text.trim().length).toBeGreaterThan(10);
}

describe("the start", () => {
  test("each listener exists before the first read of the state (PR #609, point 2)", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    const firstRead = phone.order.indexOf("state");
    expect(firstRead).toBeGreaterThan(0);
    const listens = phone.order.filter((entry) => entry.startsWith("listen "));
    expect(listens.sort()).toEqual(SHELL_EVENTS.map((event) => `listen ${event}`).sort());
    expect(phone.order.slice(0, firstRead).filter((entry) => !entry.startsWith("listen "))).toEqual(
      [],
    );
    expect(phone.api.onLockedAnswer).toHaveBeenCalledOnce();
  });

  test("the shell says that it starts while the first read waits", async () => {
    const phone = fakePhoneApi();
    const read = pending<PhoneView>();
    phone.api.state.mockReturnValueOnce(read.promise);
    await show(phone);
    expect(screen.getByText(STARTING_TEXT)).toBeTruthy();
    await settle(() => read.resolve(openView()));
    expect(screen.getByRole("main", { name: "The app" })).toBeTruthy();
  });

  test("a failed read shows its text and Try again", async () => {
    const phone = fakePhoneApi();
    phone.api.state.mockRejectedValueOnce({ kind: "internal", message: "the store broke" });
    await show(phone);
    expect(screen.getByRole("alert").textContent).toContain("the store broke");
    await click("Try again");
    expect(screen.getByRole("main", { name: "The app" })).toBeTruthy();
  });

  test("the listeners stop when the shell goes", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    expect(phone.listenerCount()).toBe(SHELL_EVENTS.length);
    cleanup();
    expect(phone.listenerCount()).toBe(0);
  });
});

describe("the cover (PR #609, point 1)", () => {
  test("phone://cover puts a plain cover over the screen, and takes it away", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() => phone.emit(PHONE_EVENTS.cover, { cover: true }));
    const cover = screen.getByTestId("phone-cover");
    expect(cover.textContent).toBe("");
    expect(document.querySelector(".phone-shell")?.hasAttribute("inert")).toBe(true);
    await settle(() => phone.emit(PHONE_EVENTS.cover, { cover: false }));
    expect(screen.queryByTestId("phone-cover")).toBeNull();
    expect(document.querySelector(".phone-shell")?.hasAttribute("inert")).toBe(false);
  });
});

describe("the lock (PR #609, points 2, 3 and 6)", () => {
  test("phone://locked unmounts the app with each state of the computer, and shows the lock", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    fireEvent.change(draft(), { target: { value: "a secret draft" } });
    await settle(() =>
      phone.emit(PHONE_EVENTS.notice, {
        kind: "removed",
        roomName: "Desk",
        memberName: "Old",
        count: 1,
      }),
    );
    expect(noticesText()).toContain('The phone "Old" was removed.');
    phone.setView(lockedView());
    await settle(() => phone.emit(PHONE_EVENTS.locked));
    expect(screen.queryByRole("main", { name: "The app" })).toBeNull();
    expect(screen.queryByText(/a secret draft/)).toBeNull();
    expect(noticesText()).not.toContain("was removed");
    expect(document.body.textContent).not.toContain(COMPUTER.called);
    expect(screen.getByRole("heading", { name: LOCKED_TITLE })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Unlock" })).toBeTruthy();
    expect(screen.getByRole("button", { name: `${START_AGAIN_LABEL}…` })).toBeTruthy();
    expect(clearParseCache).toHaveBeenCalled();
    // After the unlock the app mounts again, with no state of before.
    phone.setView(openView());
    await click("Unlock");
    expect(draft().value).toBe("");
    // The notices of before the lock went from memory too.
    expect(noticesText()).not.toContain("was removed");
  });

  test("the lock drops the view at once, before the read of the locked state answers", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    phone.api.state.mockReturnValueOnce(new Promise(() => undefined));
    await settle(() => phone.emit(PHONE_EVENTS.locked));
    expect(screen.queryByRole("main", { name: "The app" })).toBeNull();
    expect(screen.getByRole("heading", { name: LOCKED_TITLE })).toBeTruthy();
  });

  test("the view of a locked app holds nothing of a computer (design 16.1)", () => {
    const full = openView({
      listProblem: "The list cannot be read.",
      settingsProblem: "The settings cannot be read.",
      keyProblem: "The key cannot be read.",
      pairing: { digits: "123456", computerName: "Desk three" },
    });
    expect(shellLockedView(full)).toEqual({
      ...full,
      locked: true,
      shortKey: null,
      keyProblem: null,
      listProblem: null,
      settingsProblem: null,
      computers: [],
      open: null,
      link: null,
      pairing: null,
      settings: null,
    });
    const text = JSON.stringify(shellLockedView(full));
    for (const secret of [
      COMPUTER.called,
      COMPUTER.key,
      OTHER_COMPUTER.called,
      "Desk three",
      "e5e5e5e5",
    ]) {
      expect(text).not.toContain(secret);
    }
  });

  test("a read of the lock that answers after the read of the unlock changes nothing", async () => {
    const phone = fakePhoneApi(lockedView());
    await show(phone);
    const lockRead = pending<PhoneView>();
    const unlockRead = pending<PhoneView>();
    phone.api.state.mockReturnValueOnce(lockRead.promise).mockReturnValueOnce(unlockRead.promise);
    await settle(() => phone.emit(PHONE_EVENTS.locked));
    await settle(() => phone.emit(PHONE_EVENTS.unlocked));
    await settle(() => unlockRead.resolve(openView()));
    expect(screen.getByRole("main", { name: "The app" })).toBeTruthy();
    // The slow read of the lock answers last: the app stays.
    await settle(() => lockRead.resolve(lockedView()));
    expect(screen.getByRole("main", { name: "The app" })).toBeTruthy();
    expect(screen.queryByRole("heading", { name: LOCKED_TITLE })).toBeNull();
  });

  test("the answer 'The app is locked' of any command shows the lock screen, not an error", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    phone.setView(lockedView());
    await settle(() => phone.lockedAnswer());
    expect(screen.getByRole("heading", { name: LOCKED_TITLE })).toBeTruthy();
    expect(screen.queryByRole("main", { name: "The app" })).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("a read that started before the lock gives nothing after it", async () => {
    const phone = fakePhoneApi(lockedView());
    const late = pending<PhoneView>();
    phone.api.state.mockReturnValueOnce(late.promise);
    await show(phone);
    await settle(() => phone.emit(PHONE_EVENTS.locked));
    expect(screen.getByRole("heading", { name: LOCKED_TITLE })).toBeTruthy();
    // The old read answers late with the content of the computer.
    await settle(() => late.resolve(openView()));
    expect(screen.queryByRole("main", { name: "The app" })).toBeNull();
    expect(screen.getByRole("heading", { name: LOCKED_TITLE })).toBeTruthy();
  });

  test("Unlock waits for the confirmation; a refused prompt says that the app is still locked", async () => {
    const phone = fakePhoneApi(lockedView());
    const answer = pending<boolean>();
    phone.api.unlock.mockReturnValueOnce(answer.promise);
    await show(phone);
    await click("Unlock");
    expect(screen.getByText(UNLOCK_WAITING)).toBeTruthy();
    await settle(() => answer.resolve(false));
    expect(screen.getByText(NOT_UNLOCKED)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Unlock" })).toBeTruthy();
  });

  test("phone://unlocked reads the state again", async () => {
    const phone = fakePhoneApi(lockedView());
    await show(phone);
    phone.setView(openView());
    await settle(() => phone.emit(PHONE_EVENTS.unlocked));
    expect(screen.getByRole("main", { name: "The app" })).toBeTruthy();
  });

  test("Start again on the lock screen asks first, says what it removes, and is busy while it runs", async () => {
    const phone = fakePhoneApi(lockedView());
    const run = pending<void>();
    phone.api.startAgain.mockReturnValueOnce(run.promise);
    await show(phone);
    await click(`${START_AGAIN_LABEL}…`);
    expect(screen.getByText(START_AGAIN_QUESTION)).toBeTruthy();
    expect(phone.api.startAgain).not.toHaveBeenCalled();
    await click(START_AGAIN_LABEL);
    expect(phone.api.startAgain).toHaveBeenCalledOnce();
    expect(screen.getByText(START_AGAIN_BUSY)).toBeTruthy();
    expect(screen.queryByRole("button", { name: START_AGAIN_LABEL })).toBeNull();
    // The io error of the phone Rust (PR #609, point 7).
    const message = "Not all was removed. Start again on this phone once more.";
    await settle(() => run.reject({ kind: "io", message }));
    expect(screen.getByRole("alert").textContent).toBe(message);
    expect(screen.getByRole("button", { name: `${START_AGAIN_LABEL}…` })).toBeTruthy();
  });

  test("Cancel of the question does nothing", async () => {
    const phone = fakePhoneApi(lockedView());
    await show(phone);
    await click(`${START_AGAIN_LABEL}…`);
    await click("Cancel");
    expect(phone.api.startAgain).not.toHaveBeenCalled();
    expect(screen.queryByText(START_AGAIN_QUESTION)).toBeNull();
  });
});

describe("a key that does not read (PR #609, point 5)", () => {
  test("shows the text of the phone Rust and Start again", async () => {
    const text =
      "The key store of this phone is locked. Unlock the phone, then open the app again.";
    const phone = fakePhoneApi(openView({ keyProblem: text, open: null, computers: [] }));
    await show(phone);
    expect(screen.getByRole("alert").textContent).toBe(text);
    await click(`${START_AGAIN_LABEL}…`);
    phone.setView(openView({ open: null, computers: [] }));
    await click(START_AGAIN_LABEL);
    expect(phone.api.startAgain).toHaveBeenCalledOnce();
    // The browser keeps the page: the state is read again.
    expect(screen.getByText(NO_COMPUTER_TEXT)).toBeTruthy();
  });
});

describe("the list of computers", () => {
  test("with no computer, the list says how to pair", async () => {
    const phone = fakePhoneApi(openView({ open: null, computers: [], link: null }));
    await show(phone);
    expect(screen.getByText(NO_COMPUTER_TEXT)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Pair a computer" })).toBeTruthy();
  });

  test("Open opens a computer, and the app shows when it answers", async () => {
    const closed = { ...COMPUTER, open: false };
    const phone = fakePhoneApi(openView({ open: null, computers: [closed], link: null }));
    await show(phone);
    phone.setView(openView());
    await click(`Open ${COMPUTER.called}`);
    expect(phone.api.open).toHaveBeenCalledWith(COMPUTER.key);
    expect(screen.getByRole("main", { name: "The app" })).toBeTruthy();
  });

  test("the text of a list that did not read shows", async () => {
    const text = "The list of computers cannot be read.";
    const phone = fakePhoneApi(
      openView({ open: null, computers: [], listProblem: text, link: null }),
    );
    await show(phone);
    expect(screen.getByRole("alert").textContent).toBe(text);
  });

  test("Remove asks first; a computer that did not confirm gets its sentence (PR #609, point 7)", async () => {
    const phone = fakePhoneApi(openView({ open: null, link: null }));
    phone.api.removeComputer.mockResolvedValueOnce({ toldTheComputer: false });
    await show(phone);
    await click(`Remove ${OTHER_COMPUTER.called}…`);
    expect(phone.api.removeComputer).not.toHaveBeenCalled();
    phone.setView(openView({ open: null, link: null, computers: [COMPUTER] }));
    await click("Remove");
    expect(phone.api.removeComputer).toHaveBeenCalledWith(OTHER_COMPUTER.key);
    expect(screen.getByText(NOT_TOLD_TEXT)).toBeTruthy();
  });

  test("Choose another computer opens the list, and Back returns to the open computer", async () => {
    const phone = fakePhoneApi(openView({ link: { kind: "connecting" } }));
    await show(phone);
    await click(CHOOSE_ANOTHER);
    expect(screen.getByRole("heading", { name: "Computers" })).toBeTruthy();
    await click("Back to the computer");
    expect(screen.getByRole("heading", { name: "Connecting" })).toBeTruthy();
  });

  test("phone://computers reads the list again", async () => {
    const phone = fakePhoneApi(openView({ open: null, link: null, computers: [] }));
    await show(phone);
    phone.setView(openView({ open: null, link: null, computers: [{ ...OTHER_COMPUTER }] }));
    await settle(() => phone.emit(PHONE_EVENTS.computers));
    expect(screen.getByText(OTHER_COMPUTER.called)).toBeTruthy();
  });
});

describe("pairing (design 8.1; PR #609, points 11 and 12)", () => {
  async function startPairing(phone: FakePhone): Promise<void> {
    await show(phone);
    await click("Pair a computer");
  }

  const empty = () => openView({ open: null, computers: [], link: null });

  test("the text, then 'Connecting', then the six digits, then the computer", async () => {
    const phone = fakePhoneApi(empty());
    const begin = pending<{ digits: string; computerName: string | null }>();
    phone.api.pairBegin.mockReturnValueOnce(begin.promise);
    const finish = pending<typeof COMPUTER>();
    phone.api.pairFinish.mockReturnValueOnce(finish.promise);
    await startPairing(phone);
    expect(screen.getByRole("button", { name: "Pair" })).toHaveProperty("disabled", true);
    fireEvent.change(screen.getByLabelText("The text that the computer shows"), {
      target: { value: "aichatrooms-pair:fake" },
    });
    await click("Pair");
    expect(phone.api.pairBegin).toHaveBeenCalledWith("aichatrooms-pair:fake");
    expect(screen.getByText(PAIR_BEGIN_BUSY)).toBeTruthy();
    await settle(() => begin.resolve({ digits: "482915", computerName: "Desk three" }));
    expect(screen.getByText("482915")).toBeTruthy();
    expect(screen.getByText(PAIR_DIGITS_TEXT)).toBeTruthy();
    expect(screen.getByText("Desk three")).toBeTruthy();
    expect(phone.api.pairFinish).toHaveBeenCalledOnce();
    phone.setView(openView());
    await settle(() => finish.resolve(COMPUTER));
    expect(screen.getByRole("main", { name: "The app" })).toBeTruthy();
  });

  test("the camera button shows only when the phone Rust says that a scan works", async () => {
    const phone = fakePhoneApi(empty());
    await startPairing(phone);
    expect(screen.queryByRole("button", { name: "Scan the code" })).toBeNull();
    cleanup();
    const scanning = fakePhoneApi({ ...empty(), canScan: true });
    await startPairing(scanning);
    await click("Scan the code");
    expect(scanning.api.scan).toHaveBeenCalledOnce();
    expect(scanning.api.pairBegin).toHaveBeenCalledWith("aichatrooms-pair:fake");
  });

  test("a failed scan or begin shows its text on the form", async () => {
    const phone = fakePhoneApi({ ...empty(), canScan: true });
    phone.api.scan.mockRejectedValueOnce({ kind: "unavailable", message: "The camera is off." });
    await startPairing(phone);
    await click("Scan the code");
    expect(screen.getByRole("alert").textContent).toBe("The camera is off.");
    phone.api.pairBegin.mockRejectedValueOnce({
      kind: "unavailable",
      message: "Another device used this code. Choose 'Do not allow' at the computer.",
    });
    fireEvent.change(screen.getByLabelText("The text that the computer shows"), {
      target: { value: "x" },
    });
    await click("Pair");
    expect(screen.getByRole("alert").textContent).toBe(
      "Another device used this code. Choose 'Do not allow' at the computer.",
    );
  });

  test("Back during the digits is busy until the phone answers, then shows 'pairing stopped'", async () => {
    const phone = fakePhoneApi(empty());
    const finish = pending<typeof COMPUTER>();
    phone.api.pairFinish.mockReturnValueOnce(finish.promise);
    const cancel = pending<void>();
    phone.api.pairCancel.mockReturnValueOnce(cancel.promise);
    await startPairing(phone);
    fireEvent.change(screen.getByLabelText("The text that the computer shows"), {
      target: { value: "x" },
    });
    await click("Pair");
    await click("Back");
    expect(phone.api.pairCancel).toHaveBeenCalledOnce();
    expect(screen.getByText(PAIR_STOPPING)).toBeTruthy();
    // A second Back does not leave while the phone stops.
    await click("Back");
    expect(screen.getByText(PAIR_STOPPING)).toBeTruthy();
    const sentence =
      "You stopped the pairing, so this phone did not save the computer. If the computer lists this phone, remove it there.";
    await settle(() => finish.reject({ kind: "pairing_stopped", message: sentence }));
    expect(screen.getByText(sentence)).toBeTruthy();
    expect(screen.queryByText(PAIR_STOPPING)).toBeNull();
    await settle(() => cancel.resolve());
    expect(screen.getByText(sentence)).toBeTruthy();
  });

  test("the busy state ends when pair_cancel answers, also with no answer of pair_finish", async () => {
    const phone = fakePhoneApi(empty());
    phone.api.pairFinish.mockReturnValueOnce(new Promise(() => undefined));
    await startPairing(phone);
    fireEvent.change(screen.getByLabelText("The text that the computer shows"), {
      target: { value: "x" },
    });
    await click("Pair");
    await click("Back");
    expect(screen.queryByText(PAIR_STOPPING)).toBeNull();
    expect(screen.getByText(NO_COMPUTER_TEXT)).toBeTruthy();
  });

  test("Back during a scan ends the scan in the phone Rust and drops its late code", async () => {
    const phone = fakePhoneApi({ ...empty(), canScan: true });
    const scan = pending<string>();
    phone.api.scan.mockReturnValueOnce(scan.promise);
    await startPairing(phone);
    await click("Scan the code");
    await click("Back");
    expect(phone.api.pairCancel).toHaveBeenCalledOnce();
    expect(screen.getByText(NO_COMPUTER_TEXT)).toBeTruthy();
    await settle(() => scan.resolve("aichatrooms-pair:late"));
    expect(phone.api.pairBegin).not.toHaveBeenCalled();
  });

  test("Back before the digits stops the late answer of the begin", async () => {
    const phone = fakePhoneApi(empty());
    const begin = pending<{ digits: string; computerName: string | null }>();
    phone.api.pairBegin.mockReturnValueOnce(begin.promise);
    await startPairing(phone);
    fireEvent.change(screen.getByLabelText("The text that the computer shows"), {
      target: { value: "x" },
    });
    await click("Pair");
    await click("Back");
    expect(screen.getByText(NO_COMPUTER_TEXT)).toBeTruthy();
    await settle(() => begin.resolve({ digits: "111111", computerName: null }));
    expect(screen.queryByText("111111")).toBeNull();
    expect(phone.api.pairCancel).toHaveBeenCalledOnce();
    expect(phone.api.pairFinish).not.toHaveBeenCalled();
  });

  test("a refusal of the computer at the end returns to the form with its sentence", async () => {
    const phone = fakePhoneApi(empty());
    phone.api.pairFinish.mockRejectedValueOnce({
      kind: "unavailable",
      message: "The computer did not allow this phone.",
    });
    await startPairing(phone);
    fireEvent.change(screen.getByLabelText("The text that the computer shows"), {
      target: { value: "x" },
    });
    await click("Pair");
    expect(screen.getByRole("alert").textContent).toBe("The computer did not allow this phone.");
  });
});

describe("the link (design 12)", () => {
  test("'Connecting' from the first frame, with the name and Choose another computer", async () => {
    const phone = fakePhoneApi(openView({ link: { kind: "connecting" } }));
    await show(phone);
    expect(screen.getByRole("heading", { name: "Connecting" })).toBeTruthy();
    expect(screen.getByText(`Connecting to ${COMPUTER.called}…`)).toBeTruthy();
    expect(screen.getByRole("button", { name: CHOOSE_ANOTHER })).toBeTruthy();
    expect(screen.queryByRole("main", { name: "The app" })).toBeNull();
  });

  const REASONS: Reason[] = [
    { kind: "not_paired" },
    { kind: "version", side: "phone" },
    { kind: "version", side: "computer" },
    { kind: "remote_off" },
    { kind: "replaced" },
    { kind: "stopping", update: false },
    { kind: "stopping", update: true },
    { kind: "bad_frame" },
    { kind: "unreachable" },
    { kind: "waits_for_password" },
    { kind: "offline" },
    { kind: "code_used" },
    { kind: "wrong_code" },
    { kind: "no_code" },
    { kind: "declined" },
    { kind: "too_many_phones" },
    { kind: "bad_device_key" },
    { kind: "settings_changed" },
    { kind: "key_store_refused" },
    { kind: "key_store_locked" },
    { kind: "key_store_failed" },
    { kind: "no_key_store" },
    { kind: "key_unreadable" },
    { kind: "no_relay" },
    { kind: "endpoint_failed" },
  ];

  test.each(REASONS)("before the first connection, %o shows its sentence", async (reason) => {
    const phone = fakePhoneApi(openView({ link: { kind: "stopped", reason } }));
    await show(phone);
    expect(screen.getByRole("status").textContent).toContain(reasonText(reason));
    await click("Try again now");
    expect(phone.api.retry).toHaveBeenCalledOnce();
    expectWords();
  });

  test.each(REASONS)(
    "after the first connection, %o shows in the line over the app",
    async (reason) => {
      const phone = fakePhoneApi();
      await show(phone);
      await settle(() =>
        phone.emit(PHONE_EVENTS.link, {
          kind: "retrying",
          reason,
          nextTryAt: 0,
        } satisfies LinkState),
      );
      expect(screen.getByRole("main", { name: "The app" })).toBeTruthy();
      expect(document.querySelector(".phone-offline-line")?.textContent).toContain(
        reasonText(reason),
      );
      await settle(() => phone.emit(PHONE_EVENTS.link, CONNECTED));
      expect(document.querySelector(".phone-offline-line")).toBeNull();
    },
  );

  test("the line says 'No connection' while the link connects again", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() => phone.emit(PHONE_EVENTS.link, { kind: "connecting" }));
    expect(document.querySelector(".phone-offline-line")?.textContent).toBe(NO_CONNECTION_TEXT);
  });

  test("a stop that does not try again offers Try again and Choose another computer in the line", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() =>
      phone.emit(PHONE_EVENTS.link, { kind: "stopped", reason: { kind: "remote_off" } }),
    );
    await click("Try again now");
    expect(phone.api.retry).toHaveBeenCalledOnce();
    await click(CHOOSE_ANOTHER);
    expect(screen.getByRole("heading", { name: "Computers" })).toBeTruthy();
  });

  // The real order of the client (`run` in src-tauri/remote/src/client.rs):
  // `connecting` at the start of each try, then `retrying` with the reason;
  // a wait of at most 30 s between two tries (`RETRY_MAX`).
  const UNREACHABLE: LinkState = {
    kind: "retrying",
    reason: { kind: "unreachable" },
    nextTryAt: 0,
  };

  /** One try of the client: `connecting`, 5 s of dial, then `retrying(unreachable)`, then a wait of 25 s. */
  async function oneTry(phone: FakePhone, after: LinkState = UNREACHABLE): Promise<void> {
    await settle(() => phone.emit(PHONE_EVENTS.link, { kind: "connecting" }));
    await act(async () => {
      vi.advanceTimersByTime(5_000);
    });
    await settle(() => phone.emit(PHONE_EVENTS.link, after));
    await act(async () => {
      vi.advanceTimersByTime(25_000);
    });
  }

  test("after a restart for an update and 2 minutes of tries with no answer, the hint shows (design 9.5)", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const phone = fakePhoneApi();
    await show(phone);
    const line = () => document.querySelector(".phone-offline-line")?.textContent ?? "";
    // The computer closes with `Stopping` for an update; the client waits, then tries.
    await settle(() =>
      phone.emit(PHONE_EVENTS.link, {
        kind: "retrying",
        reason: { kind: "stopping", update: true },
        nextTryAt: 0,
      }),
    );
    expect(line()).toContain("The app on the computer restarts for an update.");
    await act(async () => {
      vi.advanceTimersByTime(1_000);
    });
    // 3 tries: 90 s with no answer. No hint yet, and the sentence stays during each try.
    for (let n = 0; n < 3; n += 1) {
      await settle(() => phone.emit(PHONE_EVENTS.link, { kind: "connecting" }));
      expect(line()).toContain("Trying again…");
      await act(async () => {
        vi.advanceTimersByTime(5_000);
      });
      await settle(() => phone.emit(PHONE_EVENTS.link, UNREACHABLE));
      await act(async () => {
        vi.advanceTimersByTime(25_000);
      });
    }
    expect(line()).toContain(reasonText({ kind: "unreachable" }));
    expect(line()).not.toContain(PASSWORD_HINT);
    // 2 more tries: past 2 minutes. The hint shows, also during the next `connecting`.
    await oneTry(phone);
    await oneTry(phone);
    expect(line()).toContain(PASSWORD_HINT);
    await settle(() => phone.emit(PHONE_EVENTS.link, { kind: "connecting" }));
    expect(line()).toContain(PASSWORD_HINT);
    // A connection ends it.
    await settle(() => phone.emit(PHONE_EVENTS.link, CONNECTED));
    expect(document.querySelector(".phone-offline-line")).toBeNull();
  });

  test("the phone never saw the close: 2 minutes with no answer give the hint (P2-C)", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const phone = fakePhoneApi();
    await show(phone);
    const line = () => document.querySelector(".phone-offline-line")?.textContent ?? "";
    for (let n = 0; n < 3; n += 1) await oneTry(phone);
    expect(line()).toContain(reasonText({ kind: "unreachable" }));
    expect(line()).not.toContain(PASSWORD_HINT);
    await oneTry(phone);
    await oneTry(phone);
    expect(line()).toContain(PASSWORD_HINT);
  });

  test("an update, then a lock and an unlock, then 2 minutes with no answer give the hint (P2-C)", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() =>
      phone.emit(PHONE_EVENTS.link, {
        kind: "retrying",
        reason: { kind: "stopping", update: true },
        nextTryAt: 0,
      }),
    );
    // Locked: the phone Rust sends no link state, the shell forgets the computer.
    phone.setView(lockedView());
    await settle(() => phone.emit(PHONE_EVENTS.locked));
    phone.setView(openView({ link: UNREACHABLE }));
    await settle(() => phone.emit(PHONE_EVENTS.unlocked));
    const text = () => document.body.textContent ?? "";
    expect(text()).toContain(reasonText({ kind: "unreachable" }));
    expect(text()).not.toContain(PASSWORD_HINT);
    await act(async () => {
      vi.advanceTimersByTime(25_000);
    });
    for (let n = 0; n < 4; n += 1) await oneTry(phone);
    expect(text()).toContain(PASSWORD_HINT);
  });

  test("a phone with no network gets no hint, also after 4 minutes of tries", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const phone = fakePhoneApi();
    await show(phone);
    const offline: LinkState = { kind: "retrying", reason: { kind: "offline" }, nextTryAt: 0 };
    for (let n = 0; n < 8; n += 1) await oneTry(phone, offline);
    const line = document.querySelector(".phone-offline-line")?.textContent ?? "";
    expect(line).toContain(reasonText({ kind: "offline" }));
    expect(line).not.toContain(PASSWORD_HINT);
  });

  test("the memory of a link goes with its computer: another computer starts with 'Connecting to …' (N9)", async () => {
    const phone = fakePhoneApi(openView({ link: UNREACHABLE }));
    await show(phone);
    expect(screen.getByRole("status").textContent).toContain(reasonText({ kind: "unreachable" }));
    await click(CHOOSE_ANOTHER);
    phone.setView(
      openView({
        open: OTHER_COMPUTER.key,
        link: { kind: "connecting" },
        computers: [
          { ...COMPUTER, open: false },
          { ...OTHER_COMPUTER, open: true },
        ],
      }),
    );
    await click(`Open ${OTHER_COMPUTER.called}`);
    expect(screen.getByRole("status").textContent).toBe(`Connecting to ${OTHER_COMPUTER.called}…`);
  });

  test("on 'Connecting', the sentence and the buttons keep their place during each try (P1-A)", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const phone = fakePhoneApi(openView({ link: UNREACHABLE }));
    await show(phone);
    const names = () => screen.getAllByRole("button").map((button) => button.textContent);
    const before = names();
    expect(before).toEqual(["Try again now", CHOOSE_ANOTHER]);
    await settle(() => phone.emit(PHONE_EVENTS.link, { kind: "connecting" }));
    expect(names()).toEqual(before);
    expect(screen.getByRole("button", { name: "Try again now" })).toHaveProperty("disabled", true);
    expect(screen.getByRole("status").textContent).toBe(
      `${reasonText({ kind: "unreachable" })} Trying again…`,
    );
    await settle(() => phone.emit(PHONE_EVENTS.link, UNREACHABLE));
    expect(names()).toEqual(before);
    expect(screen.getByRole("button", { name: "Try again now" })).toHaveProperty("disabled", false);
  });

  test("a link that stopped has the heading 'No connection', not 'Connecting' (P3-2)", async () => {
    const phone = fakePhoneApi(
      openView({ link: { kind: "stopped", reason: { kind: "remote_off" } } }),
    );
    await show(phone);
    expect(screen.getByRole("heading", { name: "No connection" })).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "Connecting" })).toBeNull();
  });

  test("the buttons of a stopped link stay in the line during the try of 'Try again now'", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() =>
      phone.emit(PHONE_EVENTS.link, { kind: "stopped", reason: { kind: "remote_off" } }),
    );
    expect(screen.getByRole("button", { name: CHOOSE_ANOTHER })).toBeTruthy();
    await settle(() => phone.emit(PHONE_EVENTS.link, { kind: "connecting" }));
    expect(screen.getByRole("button", { name: CHOOSE_ANOTHER })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Try again now" })).toHaveProperty("disabled", true);
  });

  test("a payload that is not a link changes nothing", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() => phone.emit(PHONE_EVENTS.link, "nonsense"));
    expect(document.querySelector(".phone-offline-line")).toBeNull();
  });
});

describe("the notices (design 17; PR #608, PR #609 point 8)", () => {
  const TEXTS: [string, string][] = [
    ["removed", 'The phone "Old phone" was removed.'],
    ["not_saved", 'The removal is in effect, but "Desk one" did not save it.'],
    ["not_removed", '"Desk one" did not remove the phone. The list of phones is as before.'],
    ["removal_pending", "The removal did not end yet."],
    ["new_phone", 'A new phone "Old phone" connected to "Desk one".'],
  ];

  test.each(TEXTS)("%s gets its text in the box of the app", async (kind, text) => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() =>
      phone.emit(PHONE_EVENTS.notice, {
        kind,
        roomName: "Desk one",
        memberName: "Old phone",
        count: 1,
      }),
    );
    const box = document.querySelector(".phone-shell-notices");
    expect(box?.textContent).toContain(text);
    await click("OK");
    expect(document.querySelector(".phone-shell-notices")).toBeNull();
  });

  test("a notice that the app shows itself does not go into the box", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() =>
      phone.emit(PHONE_EVENTS.notice, {
        kind: "approval",
        roomName: "R",
        memberName: null,
        count: 1,
      }),
    );
    expect(document.querySelector(".phone-shell-notices")).toBeNull();
  });

  test("an added field (roomId) and an unknown kind break nothing", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() =>
      phone.emit(PHONE_EVENTS.notice, {
        kind: "a_later_kind",
        roomName: "R",
        memberName: null,
        count: 1,
        roomId: "room-1",
      }),
    );
    expect(noticesText()).toContain("Something on your computer needs your attention.");
    await settle(() => phone.emit(PHONE_EVENTS.notice, { kind: "removed", roomId: "x" }));
    expect(noticesText()).toContain('The phone "?" was removed.');
    await settle(() => phone.emit(PHONE_EVENTS.notice, null));
  });

  test("each name is isolated from the text around it, with no control or direction character (P3-6)", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() =>
      phone.emit(PHONE_EVENTS.notice, {
        kind: "new_phone",
        roomName: "Desk\u202e one\u0007",
        memberName: "\u2066Pixel\u2069\n",
        count: 1,
      }),
    );
    const names = [...document.querySelectorAll(".phone-shell-notices bdi")].map(
      (element) => element.textContent,
    );
    expect(names).toEqual(["Pixel", "Desk one"]);
    expect(noticesText()).toContain('A new phone "Pixel" connected to "Desk one".');
  });

  test("phone://restarted says that an action on the way is not known", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() => phone.emit(PHONE_EVENTS.restarted));
    expect(screen.getByRole("alert").textContent).toContain(RESTARTED_TEXT);
  });
});

describe("no empty screen", () => {
  const STATES: [string, PhoneView][] = [
    ["locked", lockedView()],
    ["key problem", openView({ keyProblem: "The key cannot be read.", computers: [], open: null })],
    ["no computer", openView({ computers: [], open: null, link: null })],
    ["a computer, none open", openView({ open: null, link: null })],
    ["connecting", openView({ link: { kind: "connecting" } })],
    ["link not known yet", openView({ link: null })],
    ["open and connected", openView()],
  ];

  test.each(STATES)("%s", async (_name, view) => {
    const phone = fakePhoneApi(view);
    await show(phone);
    expectWords();
  });
});

// ---------------------------------------------------------------------------
// The room in front (phone design 6.3; review of PR #626, P2-A)

/** An app that says its room as the phone layout of `App.tsx` does. */
function RoomApp(props: { start: string | null }): JSX.Element {
  const tell = useContext(RoomInFrontContext);
  const [room, setRoom] = useState(props.start);
  useEffect(() => {
    tell?.(room, room === null ? null : `Room ${room}`);
  }, [tell, room]);
  return (
    <main aria-label="The app">
      <h1>The rooms</h1>
      <button type="button" onClick={() => setRoom("r1")}>
        Open r1
      </button>
      <button type="button" onClick={() => setRoom("r2")}>
        Open r2
      </button>
      <button type="button" onClick={() => setRoom(null)}>
        Leave the room
      </button>
    </main>
  );
}

describe("the room in front", () => {
  async function showRooms(phone: FakePhone, start: string | null = null): Promise<void> {
    render(<PhoneShell api={phone.api} renderApp={() => <RoomApp start={start} />} />);
    await settle();
  }
  const calls = (phone: FakePhone) => phone.api.interest.mock.calls;
  const last = (phone: FakePhone) => calls(phone).at(-1);

  test("the shell says the room that shows, each change, and the leave", async () => {
    const phone = fakePhoneApi();
    await showRooms(phone);
    expect(calls(phone)).toEqual([[null, null]]);
    await click("Open r1");
    expect(last(phone)).toEqual(["r1", "Room r1"]);
    await click("Open r2");
    expect(last(phone)).toEqual(["r2", "Room r2"]);
    await click("Leave the room");
    expect(last(phone)).toEqual([null, null]);
    // No call when nothing changed.
    const count = calls(phone).length;
    await click("Leave the room");
    expect(calls(phone).length).toBe(count);
  });

  test("another screen of the shell shows no room", async () => {
    const phone = fakePhoneApi();
    await showRooms(phone, "r1");
    expect(last(phone)).toEqual(["r1", "Room r1"]);
    await settle(() =>
      phone.emit(PHONE_EVENTS.link, { kind: "stopped", reason: { kind: "remote_off" } }),
    );
    await click(CHOOSE_ANOTHER);
    expect(screen.getByRole("heading", { name: COMPUTERS_TITLE })).toBeTruthy();
    expect(last(phone)).toEqual([null, null]);
  });

  test("no call while locked, and no room stays after the lock", async () => {
    const phone = fakePhoneApi();
    await showRooms(phone, "r1");
    expect(last(phone)).toEqual(["r1", "Room r1"]);
    phone.setView(lockedView());
    const count = calls(phone).length;
    await settle(() => phone.emit(PHONE_EVENTS.locked));
    expect(screen.getByRole("heading", { name: LOCKED_TITLE })).toBeTruthy();
    expect(calls(phone).length).toBe(count);
    // The unlock: the shell says the room again from nothing. An app that
    // shows no room gives "no room", not the room of before the lock.
    phone.setView(openView());
    await settle(() => phone.emit(PHONE_EVENTS.unlocked));
    expect(calls(phone).slice(count)).toEqual([["r1", "Room r1"]]);
  });

  test("after a resync the shell says its room again", async () => {
    const phone = fakePhoneApi();
    await showRooms(phone, "r1");
    const count = calls(phone).length;
    await settle(() => phone.emit(EVENTS.coreResync, { lost: 0 }));
    expect(calls(phone).slice(count)).toEqual([["r1", "Room r1"]]);
  });

  test("a refused call is said again at the next resync", async () => {
    const phone = fakePhoneApi();
    phone.api.interest.mockRejectedValueOnce({ kind: "unavailable", message: "No link." });
    await showRooms(phone);
    await settle(() => phone.emit(EVENTS.coreResync, { lost: 0 }));
    expect(calls(phone)).toEqual([
      [null, null],
      [null, null],
    ]);
  });
});
