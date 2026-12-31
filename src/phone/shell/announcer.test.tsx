// A notice under a sheet (issue #616): the live region of the phone shell is
// outside each `inert` part, and gets the text of a notice that comes while
// a sheet is open.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { type JSX, useRef, useState } from "react";
import { afterEach, describe, expect, test } from "vitest";
import { Modal, OUTSIDE_INERT } from "../../features/roomSettings/Modal";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { noticeText } from "./announcer";
import { type FakePhone, fakePhoneApi, lockedView } from "./fakeApi.testing";
import { PhoneShell } from "./PhoneShell";
import { PHONE_EVENTS } from "./types";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

/** An app with a sheet, and a notice of its own (as the late notices of App.tsx). */
function SheetApp(): JSX.Element {
  const [open, setOpen] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const opener = useRef<HTMLButtonElement>(null);
  return (
    <main aria-label="The app">
      {notice !== null && (
        <div className="notice notice-error" role="alert">
          <span>{notice}</span> <button type="button">OK</button>
        </div>
      )}
      <button type="button" ref={opener} onClick={() => setOpen(true)}>
        Open the sheet
      </button>
      {open && (
        <Modal
          titleId="sheet-title"
          initialFocus={title}
          returnFocus={[opener]}
          busy={false}
          onClose={() => setOpen(false)}
        >
          <h2 id="sheet-title" ref={title} tabIndex={-1}>
            A sheet
          </h2>
          {/* A test hook: the app notice, sent from inside the sheet. */}
          <button type="button" onClick={() => setNotice("The settings were not saved.")}>
            Make an app notice
          </button>
          {/* The same element gets a new text (as a notice with the same key). */}
          <button type="button" onClick={() => setNotice("The settings were not saved again.")}>
            Change the app notice
          </button>
          <button type="button" onClick={() => setOpen(false)}>
            Close the sheet
          </button>
        </Modal>
      )}
    </main>
  );
}

async function show(phone: FakePhone): Promise<void> {
  render(<PhoneShell api={phone.api} renderApp={() => <SheetApp />} />);
  await settle();
}

function region(): HTMLElement {
  const found = document.querySelector<HTMLElement>(`[${OUTSIDE_INERT}]`);
  if (found === null) throw new Error("no live region");
  return found;
}

function click(name: string): Promise<void> {
  return settle(() => fireEvent.click(screen.getByRole("button", { name })));
}

const REMOVED = { kind: "removed", roomName: "Desk", memberName: "Old", count: 1 };

describe("the live region", () => {
  test("is a child of the body, a live region, and never inside an inert element", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    expect(region().parentElement).toBe(document.body);
    expect(region().getAttribute("aria-live")).toBe("polite");
    await click("Open the sheet");
    // The sheet made the rest of the page inert, but not the region.
    expect(document.querySelector(".phone-shell")?.closest("[inert]")).not.toBeNull();
    expect(region().closest("[inert]")).toBeNull();
  });

  test("a shell notice that comes while a sheet is open reaches it", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await click("Open the sheet");
    await settle(() => phone.emit(PHONE_EVENTS.notice, REMOVED));
    const notice = document.querySelector(".phone-shell-notices .notice");
    expect(notice?.closest("[inert]")).not.toBeNull();
    expect(region().textContent).toBe('The phone "Old" was removed.');
    // The sheet closes: the region goes empty (the notice itself is read now).
    await click("Close the sheet");
    expect(region().textContent).toBe("");
  });

  test("an app notice that comes while a sheet is open reaches it, with no button text", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await click("Open the sheet");
    await click("Make an app notice");
    expect(region().textContent).toBe("The settings were not saved.");
  });

  test("with no sheet, the notice is read where it is, and the region stays empty", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await settle(() => phone.emit(PHONE_EVENTS.notice, REMOVED));
    expect(document.querySelector(".phone-shell-notices .notice")?.closest("[inert]")).toBeNull();
    expect(region().textContent).toBe("");
  });

  test("a notice whose text changes in place is read again, with the new text", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await click("Open the sheet");
    await click("Make an app notice");
    const first = region().querySelector("p");
    await click("Change the app notice");
    expect(region().textContent).toBe("The settings were not saved again.");
    // A new element, so that a screen reader reads it as new.
    expect(region().querySelector("p")).not.toBe(first);
  });

  test("the cover (also the lock) empties the region at once", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await click("Open the sheet");
    await click("Make an app notice");
    expect(region().textContent).toBe("The settings were not saved.");
    await settle(() => phone.emit(PHONE_EVENTS.cover, { cover: true }));
    expect(region().textContent).toBe("");
    // The cover goes: the old text does not come back.
    await settle(() => phone.emit(PHONE_EVENTS.cover, { cover: false }));
    expect(region().textContent).toBe("");
  });

  test("the lock empties the region at once", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await click("Open the sheet");
    await click("Make an app notice");
    expect(region().textContent).toBe("The settings were not saved.");
    phone.setView(lockedView());
    await settle(() => phone.emit(PHONE_EVENTS.locked));
    expect(region().textContent).toBe("");
  });

  test("under the cover, nothing is read", async () => {
    const phone = fakePhoneApi();
    await show(phone);
    await click("Open the sheet");
    await settle(() => phone.emit(PHONE_EVENTS.cover, { cover: true }));
    await settle(() => phone.emit(PHONE_EVENTS.notice, REMOVED));
    expect(region().textContent).toBe("");
  });
});

describe("noticeText", () => {
  test("keeps the text and drops the buttons", () => {
    const box = document.createElement("div");
    box.innerHTML = "<span>The room   was made.</span> <button>Open</button> <button>OK</button>";
    expect(noticeText(box)).toBe("The room was made.");
  });
});
