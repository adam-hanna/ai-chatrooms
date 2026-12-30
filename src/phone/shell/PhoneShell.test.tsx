// The shell of the phone app (phone issue 4.1): each screen, each step and
// each reason, with a fake phone Rust. The acceptance: a test for each reason
// and each step, and no state shows an empty screen.

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { type JSX, useState } from "react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { LinkState } from "../../bindings/LinkState";
import type { Reason } from "../../bindings/Reason";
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
import { PhoneShell } from "./PhoneShell";
import {
  CHOOSE_ANOTHER,
  LOCKED_TITLE,
  NO_COMPUTER_TEXT,
  NO_CONNECTION_TEXT,
  NOT_TOLD_TEXT,
  NOT_UNLOCKED,
  PAIR_BEGIN_BUSY,
  PAIR_DIGITS_TEXT,
  PAIR_STOPPING,
  PASSWORD_HINT,
  PASSWORD_HINT_AFTER_MS,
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
    expect(listens.sort()).toEqual(
      Object.values(PHONE_EVENTS)
        .map((event) => `listen ${event}`)
        .sort(),
    );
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
    expect(phone.listenerCount()).toBe(Object.values(PHONE_EVENTS).length);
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
    expect(screen.getByText('The phone "Old" was removed.')).toBeTruthy();
    phone.setView(lockedView());
    await settle(() => phone.emit(PHONE_EVENTS.locked));
    expect(screen.queryByRole("main", { name: "The app" })).toBeNull();
    expect(screen.queryByText(/a secret draft/)).toBeNull();
    expect(screen.queryByText('The phone "Old" was removed.')).toBeNull();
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
    expect(screen.queryByText('The phone "Old" was removed.')).toBeNull();
  });

  test("the lock drops the view at once, before the read of the locked state answers", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    phone.api.state.mockReturnValueOnce(new Promise(() => undefined));
    await settle(() => phone.emit(PHONE_EVENTS.locked));
    expect(screen.queryByRole("main", { name: "The app" })).toBeNull();
    expect(screen.getByRole("heading", { name: LOCKED_TITLE })).toBeTruthy();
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

  test("after 2 minutes with no answer, the hint about the password shows (design 9.5)", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const phone = fakePhoneApi(
      openView({ link: { kind: "retrying", reason: { kind: "unreachable" }, nextTryAt: 0 } }),
    );
    await show(phone);
    expect(screen.getByRole("status").textContent).not.toContain(PASSWORD_HINT);
    await act(async () => {
      vi.advanceTimersByTime(PASSWORD_HINT_AFTER_MS + 10);
    });
    expect(screen.getByRole("status").textContent).toContain(PASSWORD_HINT);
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
    expect(screen.getByText("Something on your computer needs your attention.")).toBeTruthy();
    await settle(() => phone.emit(PHONE_EVENTS.notice, { kind: "removed", roomId: "x" }));
    expect(screen.getByText('The phone "?" was removed.')).toBeTruthy();
    await settle(() => phone.emit(PHONE_EVENTS.notice, null));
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
