// The settings group "This phone" (phone issue 4.1): the lock, the notices
// with their limit and "Show room and agent names", the version, the log,
// remove this computer, remove another phone, turn off remote access and
// start again on this phone.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import { NOTIFICATION_TOGGLES } from "../../features/settings/NotificationsGroup";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { PhoneShellContext } from "./context";
import {
  COMPUTER,
  type FakePhone,
  fakePhoneApi,
  NOTICE_LIMIT_TEXT,
  NOTICES_TEXT,
  OWN_SHORT_KEY,
  openView,
  pending,
  SETTINGS,
} from "./fakeApi.testing";
import { ThisPhoneGroup } from "./ThisPhone";
import {
  CHOOSE_ANOTHER,
  NEWER_PHONE_APP,
  NO_DEVICE_LOCK_TEXT,
  NOT_TOLD_TEXT,
  OWN_KEY_TEXT,
  REMOVE_COMPUTER_QUESTION,
  REQUEST_SENT_TEXT,
  SHORT_KEY_FORM,
  START_AGAIN_LABEL,
  TURN_OFF_QUESTION,
  TURN_OFF_SENT_TEXT,
} from "./texts";
import type { PhoneView } from "./types";

failOnConsoleErrors();
afterEach(() => cleanup());

function renderGroup(view: PhoneView = openView(), phone: FakePhone = fakePhoneApi(view)) {
  const refresh = vi.fn();
  const chooseComputer = vi.fn();
  render(
    <PhoneShellContext.Provider value={{ view, api: phone.api, refresh, chooseComputer }}>
      <ThisPhoneGroup />
    </PhoneShellContext.Provider>,
  );
  return { phone, refresh, chooseComputer };
}

function part(name: string) {
  return within(screen.getByRole("region", { name }));
}

function click(name: string | RegExp, inside = screen as Pick<typeof screen, "getByRole">) {
  return settle(() => fireEvent.click(inside.getByRole("button", { name })));
}

describe("This phone", () => {
  test("outside the shell it says that it is not ready, not an empty group", () => {
    render(<ThisPhoneGroup />);
    expect(screen.getByText("The settings of this phone are not ready yet.")).toBeTruthy();
  });

  test("the computer: its name, Choose another computer, and Remove with its question", async () => {
    const { phone, refresh, chooseComputer } = renderGroup();
    phone.api.removeComputer.mockResolvedValueOnce({ toldTheComputer: false });
    await settle();
    const computer = part("Computer");
    expect(computer.getByText(COMPUTER.called)).toBeTruthy();
    await click(CHOOSE_ANOTHER, computer);
    expect(chooseComputer).toHaveBeenCalledOnce();
    await click("Remove this computer…", computer);
    expect(computer.getByText(REMOVE_COMPUTER_QUESTION)).toBeTruthy();
    expect(phone.api.removeComputer).not.toHaveBeenCalled();
    await click("Remove", computer);
    expect(phone.api.removeComputer).toHaveBeenCalledWith(COMPUTER.key);
    expect(computer.getByText(NOT_TOLD_TEXT)).toBeTruthy();
    expect(refresh).toHaveBeenCalled();
  });

  test("the app lock: the switch sends the change and reads the state again", async () => {
    const { phone, refresh } = renderGroup();
    await settle();
    const lock = part("App lock");
    const box = lock.getByRole("checkbox") as HTMLInputElement;
    expect(box.checked).toBe(true);
    await settle(() => fireEvent.click(box));
    expect(phone.api.setLock).toHaveBeenCalledWith(false);
    expect(refresh).toHaveBeenCalledOnce();
    await click("Lock now", lock);
    expect(phone.api.lock).toHaveBeenCalledOnce();
  });

  test("the switch waits for the confirmation, and shows a refusal of the phone", async () => {
    const view = openView();
    const phone = fakePhoneApi(view);
    const answer = pending<typeof SETTINGS>();
    phone.api.setLock.mockReturnValueOnce(answer.promise);
    renderGroup(view, phone);
    const lock = part("App lock");
    await settle(() => fireEvent.click(lock.getByRole("checkbox")));
    expect(lock.getByText("Waiting for your confirmation…")).toBeTruthy();
    expect((lock.getByRole("checkbox") as HTMLInputElement).disabled).toBe(true);
    await settle(() => answer.reject({ kind: "unavailable", message: NO_DEVICE_LOCK_TEXT }));
    expect(lock.getByRole("alert").textContent).toBe(NO_DEVICE_LOCK_TEXT);
  });

  test("with no screen lock, a hint shows and nothing blocks (PR #609, point 6)", async () => {
    const { phone } = renderGroup(openView({ deviceLock: "none" }));
    const lock = part("App lock");
    expect(lock.getByText(NO_DEVICE_LOCK_TEXT)).toBeTruthy();
    const box = lock.getByRole("checkbox") as HTMLInputElement;
    expect(box.disabled).toBe(false);
    await settle(() => fireEvent.click(box));
    expect(phone.api.setLock).toHaveBeenCalledWith(false);
    expect((lock.getByRole("button", { name: "Lock now" }) as HTMLButtonElement).disabled).toBe(
      false,
    );
  });

  test("with a screen lock or an unknown status, no hint", async () => {
    renderGroup(openView({ deviceLock: "unknown" }));
    await settle();
    expect(screen.queryByText(NO_DEVICE_LOCK_TEXT)).toBeNull();
  });

  test("the notices: the limit, one switch for each kind, and Show room and agent names", async () => {
    const { phone } = renderGroup();
    const notices = part("Notifications");
    expect(notices.getByText(NOTICE_LIMIT_TEXT)).toBeTruthy();
    for (const toggle of NOTIFICATION_TOGGLES) {
      expect(
        (notices.getByRole("checkbox", { name: toggle.label }) as HTMLInputElement).checked,
      ).toBe(true);
    }
    const first = NOTIFICATION_TOGGLES[0];
    if (first === undefined) throw new Error("no toggle");
    await settle(() => fireEvent.click(notices.getByRole("checkbox", { name: first.label })));
    expect(phone.api.setSettings).toHaveBeenCalledWith({
      notices: { ...SETTINGS.notices, [first.key]: false },
    });
    const names = notices.getByRole("checkbox", {
      name: "Show room and agent names",
    }) as HTMLInputElement;
    expect(names.checked).toBe(false);
    await settle(() => fireEvent.click(names));
    expect(phone.api.setSettings).toHaveBeenLastCalledWith({ showNames: true });
  });

  test("a settings file that did not read shows its text", async () => {
    renderGroup(openView({ settingsProblem: "The settings of this phone cannot be read." }));
    await settle();
    expect(screen.getByText("The settings of this phone cannot be read.")).toBeTruthy();
  });

  test("remove another phone takes its short key and names it in the request", async () => {
    const { phone } = renderGroup();
    const other = part("Other phones");
    const submit = other.getByRole("button", { name: "Remove the phone" }) as HTMLButtonElement;
    expect(submit.disabled).toBe(true);
    fireEvent.change(other.getByLabelText("Short key of the other phone"), {
      target: { value: "xyz" },
    });
    expect(submit.disabled).toBe(true);
    // No error while the user types; after the field is left, a sentence says why.
    expect(other.queryByText(SHORT_KEY_FORM)).toBeNull();
    fireEvent.blur(other.getByLabelText("Short key of the other phone"));
    expect(other.getByText(SHORT_KEY_FORM)).toBeTruthy();
    fireEvent.change(other.getByLabelText("Short key of the other phone"), {
      target: { value: "AB12CD34" },
    });
    expect(submit.disabled).toBe(false);
    await settle(() => fireEvent.click(submit));
    expect(phone.api.removePhone).toHaveBeenCalledWith("ab12cd34", "ab12cd34");
    expect(other.getByText(REQUEST_SENT_TEXT)).toBeTruthy();
  });

  test("a key of 8 characters that is not a short key gets its sentence at once", async () => {
    renderGroup();
    await settle();
    const other = part("Other phones");
    const field = other.getByLabelText("Short key of the other phone");
    fireEvent.change(field, { target: { value: "ab12cd3" } });
    expect(other.queryByText(SHORT_KEY_FORM)).toBeNull();
    fireEvent.change(field, { target: { value: "ab12cd3z" } });
    expect(other.getByText(SHORT_KEY_FORM)).toBeTruthy();
  });

  test("shows the short key of this phone, and refuses it with the right way (P2-B)", async () => {
    const { phone } = renderGroup();
    await settle();
    const other = part("Other phones");
    expect(other.getByText(OWN_SHORT_KEY)).toBeTruthy();
    fireEvent.change(other.getByLabelText("Short key of the other phone"), {
      target: { value: OWN_SHORT_KEY.toUpperCase() },
    });
    expect(other.getByText(OWN_KEY_TEXT)).toBeTruthy();
    const submit = other.getByRole("button", { name: "Remove the phone" }) as HTMLButtonElement;
    expect(submit.disabled).toBe(true);
    fireEvent.submit(submit.closest("form") as HTMLFormElement);
    await settle();
    expect(phone.api.removePhone).not.toHaveBeenCalled();
  });

  test("with no key yet, the group says so", async () => {
    renderGroup(openView({ shortKey: null }));
    await settle();
    expect(screen.getByText("The short key of this phone is not known yet.")).toBeTruthy();
  });

  test("a refusal of the computer shows as it came (PR #600)", async () => {
    const view = openView();
    const phone = fakePhoneApi(view);
    const message =
      "This phone sent too many actions in the last 5 minutes. The action was not done. Wait a few minutes, then try again.";
    phone.api.removePhone.mockRejectedValueOnce({ kind: "unavailable", message });
    renderGroup(view, phone);
    const other = part("Other phones");
    fireEvent.change(other.getByLabelText("Short key of the other phone"), {
      target: { value: "ab12cd34" },
    });
    await click("Remove the phone", other);
    expect(other.getByRole("alert").textContent).toBe(message);
  });

  test("turn off remote access asks first", async () => {
    const { phone } = renderGroup();
    const remote = part("Remote access");
    await click("Turn off remote access…", remote);
    expect(remote.getByText(TURN_OFF_QUESTION)).toBeTruthy();
    expect(phone.api.turnOff).not.toHaveBeenCalled();
    await click("Turn off", remote);
    expect(phone.api.turnOff).toHaveBeenCalledOnce();
    // The answer says only that the request went: the line of the shell
    // shows "Remote access is off" when the computer did it (P3-4).
    expect(remote.getByText(TURN_OFF_SENT_TEXT)).toBeTruthy();
    expect(remote.queryByText("Remote access is off on the computer.")).toBeNull();
  });

  test("the version, and 'A newer phone app exists.' when the computer has a newer patch", async () => {
    const view = openView();
    const phone = fakePhoneApi(view);
    phone.api.appInfo.mockResolvedValueOnce({ version: "1.2.4" } as never);
    renderGroup(view, phone);
    await settle();
    const about = part("About");
    expect(about.getByText("Version of the phone app: 1.2.3")).toBeTruthy();
    expect(about.getByText(NEWER_PHONE_APP)).toBeTruthy();
  });

  test("with no connection, the phone does not ask the computer for its version", async () => {
    const { phone } = renderGroup(openView({ link: { kind: "connecting" } }));
    await settle();
    expect(phone.api.appInfo).not.toHaveBeenCalled();
    expect(screen.queryByText(NEWER_PHONE_APP)).toBeNull();
  });

  test("the log shows its lines", async () => {
    renderGroup();
    const about = part("About");
    await click("Show the log", about);
    expect(about.getByText(/line one\s+line two/)).toBeTruthy();
  });

  test("the third-party notices: the whole text of the phone Rust in a dialog (#611)", async () => {
    const { phone } = renderGroup();
    const about = part("About");
    await click("Third-party notices", about);
    expect(phone.api.thirdPartyNotices).toHaveBeenCalledOnce();
    const dialog = within(screen.getByRole("dialog", { name: "Third-party notices" }));
    expect(dialog.getByLabelText("Notices").textContent).toBe(NOTICES_TEXT);
    await click("Close", dialog);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("the third-party notices: a build with no file shows the error of the phone Rust", async () => {
    const phone = fakePhoneApi();
    phone.api.thirdPartyNotices.mockRejectedValueOnce({
      kind: "not_found",
      message: "this build has no file with the third-party notices; each release package has one",
    });
    renderGroup(openView(), phone);
    await click("Third-party notices", part("About"));
    const alert = within(screen.getByRole("dialog")).getByRole("alert");
    expect(alert.textContent).toMatch(/^The notices could not be read: /);
    expect(alert.textContent).toContain("each release package has one");
  });

  test("Start again on this phone is in the group", async () => {
    renderGroup();
    await settle();
    expect(part("Start again").getByRole("button", { name: `${START_AGAIN_LABEL}…` })).toBeTruthy();
  });
});
