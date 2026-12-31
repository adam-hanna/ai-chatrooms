// The dialog "Update" (docs/design-updater.md, section 9.2): it renders the
// rows of `updateText.ts`, sends the action of each button, and keeps the
// keyboard and the focus as the other dialogs do.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { createRef, type JSX, useRef, useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { UpdateOffer } from "../../bindings/UpdateOffer";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import { CoreError } from "../../core/errors";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import type { UpdateApi } from "./api";
import type { UpdateFacts } from "./facts";
import { UpdateDialog } from "./UpdateDialog";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

// Invented values.
const FACTS: UpdateFacts = {
  system: "linux",
  appName: "Test App",
  remote: "off",
  adHocSignature: false,
};

const OFFER: UpdateOffer = {
  version: "0.3.0",
  date: null,
  notes: "**Not bold** and https://example.invalid/not-a-link",
  action: { kind: "install" },
  skipped: false,
  path: null,
};

function status(change: Partial<UpdateStatus> = {}): UpdateStatus {
  return {
    currentVersion: "0.2.0",
    configured: true,
    autoCheck: true,
    lastCheck: null,
    offer: OFFER,
    phase: { kind: "idle" },
    error: null,
    lastInstall: null,
    system: "linux",
    ...change,
  };
}

function fakeApi(): { [K in keyof UpdateApi]: ReturnType<typeof vi.fn<UpdateApi[K]>> } {
  const done = () => Promise.resolve();
  return {
    checkForUpdate: vi.fn<UpdateApi["checkForUpdate"]>(done),
    startUpdate: vi.fn<UpdateApi["startUpdate"]>(done),
    confirmUpdate: vi.fn<UpdateApi["confirmUpdate"]>(done),
    cancelUpdate: vi.fn<UpdateApi["cancelUpdate"]>(done),
    skipUpdate: vi.fn<UpdateApi["skipUpdate"]>(done),
    dismissUpdateResult: vi.fn<UpdateApi["dismissUpdateResult"]>(done),
    openReleasePage: vi.fn<UpdateApi["openReleasePage"]>(done),
    setUpdateSettings: vi.fn<UpdateApi["setUpdateSettings"]>(done),
  };
}

/** A page with an opener button and the dialog, as the app has them. */
function Harness(props: {
  status: UpdateStatus;
  api: UpdateApi;
  facts?: UpdateFacts;
  startOpen?: boolean;
}): JSX.Element {
  const [open, setOpen] = useState(props.startOpen ?? true);
  const opener = useRef<HTMLButtonElement>(null);
  return (
    <>
      <button type="button" ref={opener} onClick={() => setOpen(true)}>
        Version 0.3.0 is available
      </button>
      {open && (
        <UpdateDialog
          status={props.status}
          facts={props.facts ?? FACTS}
          api={props.api}
          returnFocus={[opener]}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

function show(value: UpdateStatus, facts?: UpdateFacts) {
  const api = fakeApi();
  const view = render(<Harness status={value} api={api} {...(facts ? { facts } : {})} />);
  const rerender = (next: UpdateStatus) =>
    view.rerender(<Harness status={next} api={api} {...(facts ? { facts } : {})} />);
  return { api, rerender };
}

function dialog(): HTMLElement {
  return screen.getByRole("dialog");
}

function button(name: string): HTMLElement {
  return within(dialog()).getByRole("button", { name });
}

function labels(): string[] {
  return within(dialog())
    .getAllByRole("button")
    .map((item) => item.textContent ?? "");
}

describe("the offer", () => {
  test("the title, the plain text notes, and Update and restart in focus", () => {
    show(status());
    expect(dialog().getAttribute("aria-labelledby")).toBe(
      within(dialog()).getByRole("heading", { name: "Version 0.3.0" }).id,
    );
    // The notes are plain text: no Markdown and no link (section 5.1).
    const notes = within(dialog()).getByRole("region", { name: "Release notes" });
    expect(notes.textContent).toBe(OFFER.notes);
    expect(notes.querySelector("a, strong, b")).toBeNull();
    expect(labels()).toEqual(["Update and restart", "Release page", "Skip this version", "Close"]);
    // The first button downloads: the first focus goes to Close (section 9.2).
    expect(document.activeElement).toBe(button("Close"));
    expect(button("Update and restart").className).toBe("primary");
  });

  test("Update and restart starts the download; the dialog stays for its progress", async () => {
    const { api, rerender } = show(status());
    await settle(() => fireEvent.click(button("Update and restart")));
    expect(api.startUpdate).toHaveBeenCalledTimes(1);
    rerender(status({ phase: { kind: "downloading", done: 12_000_000, total: 90_000_000 } }));
    expect(within(dialog()).getByText("Downloading 12 of 90 MB")).toBeTruthy();
    // The button with the focus went: Cancel and Close are left, and Close has the focus.
    expect(labels()).toEqual(["Cancel", "Close"]);
    expect(document.activeElement).toBe(button("Close"));
  });

  test("Release page opens the page; Skip this version skips and closes", async () => {
    const { api } = show(status());
    await settle(() => fireEvent.click(button("Release page")));
    expect(api.openReleasePage).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).not.toBeNull();
    await settle(() => fireEvent.click(button("Skip this version")));
    expect(api.skipUpdate).toHaveBeenCalledWith("0.3.0");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("a place that the app cannot change: Open release page only", async () => {
    const { api } = show(
      status({
        offer: {
          ...OFFER,
          action: { kind: "open_page", reason: "shared_place" },
          path: "/opt/shared/test.AppImage",
        } as UpdateOffer,
      }),
    );
    expect(labels()).toEqual(["Open release page", "Close"]);
    expect(within(dialog()).getByText(/^Other accounts on this computer/)).toBeTruthy();
    expect(within(dialog()).getByText("/opt/shared/test.AppImage").tagName).toBe("BDI");
    await settle(() => fireEvent.click(button("Open release page")));
    expect(api.openReleasePage).toHaveBeenCalledTimes(1);
    expect(api.startUpdate).not.toHaveBeenCalled();
  });

  test("a failed call shows its error and the dialog stays", async () => {
    const { api } = show(status());
    api.startUpdate.mockRejectedValueOnce(new CoreError("unavailable", "Updates are off."));
    await settle(() => fireEvent.click(button("Update and restart")));
    expect(within(dialog()).getByRole("alert").textContent).toBe(
      "The action failed: Updates are off.",
    );
  });
});

describe("after the download", () => {
  const WORKING = [{ room: "billing", member: "impl", state: "running" as const }];

  test("agents work: Restart when they finish, Restart now and Cancel each send their answer", async () => {
    const { api, rerender } = show(status({ phase: { kind: "confirm", working: WORKING } }));
    expect(labels()).toEqual(["Restart when they finish", "Restart now", "Cancel"]);
    // No Later and no Close: the title has the first focus, not a restart button.
    expect(document.activeElement).toBe(
      within(dialog()).getByRole("heading", { name: "Version 0.3.0" }),
    );
    expect(within(dialog()).getByText("billing").tagName).toBe("BDI");
    await settle(() => fireEvent.click(button("Restart when they finish")));
    expect(api.confirmUpdate).toHaveBeenLastCalledWith("when_idle");
    await settle(() => fireEvent.click(button("Restart now")));
    expect(api.confirmUpdate).toHaveBeenLastCalledWith("now");
    rerender(status({ phase: { kind: "confirm", working: WORKING } }));
    await settle(() => fireEvent.click(button("Cancel")));
    expect(api.cancelUpdate).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("an agent that starts work while the dialog is open brings Restart when they finish", () => {
    // The core reads the list of `Confirm` again each 2 s (review of PR #579).
    const { rerender } = show(status({ phase: { kind: "confirm", working: [] } }));
    expect(labels()).toEqual(["Restart now", "Later"]);
    rerender(status({ phase: { kind: "confirm", working: WORKING } }));
    expect(labels()).toEqual(["Restart when they finish", "Restart now", "Cancel"]);
  });

  test("no agent works: Later in focus, and Later closes with no call", async () => {
    const { api } = show(status({ phase: { kind: "confirm", working: [] } }));
    expect(labels()).toEqual(["Restart now", "Later"]);
    expect(document.activeElement).toBe(button("Later"));
    await settle(() => fireEvent.click(button("Later")));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(api.confirmUpdate).not.toHaveBeenCalled();
    expect(api.cancelUpdate).not.toHaveBeenCalled();
  });

  test("remote access on: no Restart when they finish", () => {
    show(status({ phase: { kind: "confirm", working: WORKING } }), { ...FACTS, remote: "on" });
    expect(labels()).toEqual(["Restart now", "Later"]);
    expect(document.activeElement).toBe(button("Later"));
    expect(within(dialog()).getByText(/^Remote access is on\./)).toBeTruthy();
  });

  test("remote access unknown: no Restart when they finish, and its own sentence", () => {
    show(status({ phase: { kind: "confirm", working: WORKING } }), {
      ...FACTS,
      remote: "unknown",
    });
    expect(labels()).toEqual(["Restart now", "Later"]);
    expect(document.activeElement).toBe(button("Later"));
    expect(
      within(dialog()).getByText(/^The app cannot tell if remote access is on\./),
    ).toBeTruthy();
  });

  test("waiting: the agents, waits for your approval, and Close in focus", async () => {
    const { api } = show(
      status({
        phase: {
          kind: "waiting",
          working: [...WORKING, { room: "docs", member: "rev", state: "needs_approval" }],
        },
      }),
    );
    const items = within(dialog())
      .getAllByRole("listitem")
      .map((item) => item.textContent);
    expect(items).toEqual(["impl in billing", "rev in docs, waits for your approval"]);
    // No button in bold, so Enter does not restart the app or cancel.
    expect(document.activeElement).toBe(button("Close"));
    await settle(() => fireEvent.click(button("Restart now")));
    expect(api.confirmUpdate).toHaveBeenCalledWith("now");
  });

  test("the error: Try again starts the download again", async () => {
    const { api } = show(status({ error: "the download stopped" }));
    expect(within(dialog()).getByText(/^The update failed: the download stopped\./)).toBeTruthy();
    // Close removes the error in the core: the title has the first focus.
    expect(document.activeElement).toBe(
      within(dialog()).getByRole("heading", { name: "Version 0.3.0" }),
    );
    await settle(() => fireEvent.click(button("Try again")));
    expect(api.startUpdate).toHaveBeenCalledTimes(1);
  });

  test("the error: Close removes the error in the core, then closes", async () => {
    const { api } = show(status({ error: "the download stopped" }));
    await settle(() => fireEvent.click(button("Close")));
    expect(api.dismissUpdateResult).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("the error of a call goes when the row changes", async () => {
    const { api, rerender } = show(status({ phase: { kind: "confirm", working: [] } }));
    api.confirmUpdate.mockRejectedValueOnce(new CoreError("invalid", "Not now."));
    await settle(() => fireEvent.click(button("Restart now")));
    expect(within(dialog()).getByRole("alert")).toBeTruthy();
    rerender(status({ phase: { kind: "waiting", working: WORKING } }));
    expect(within(dialog()).queryByRole("alert")).toBeNull();
  });

  test("Installing and Broken show no dialog (the page covers the window)", () => {
    const { rerender } = show(status({ phase: { kind: "confirm", working: [] } }));
    rerender(status({ phase: { kind: "installing" } }));
    expect(screen.queryByRole("dialog")).toBeNull();
    rerender(
      status({
        phase: { kind: "broken", text: "for the log", previousApp: "/Applications/Test App.app" },
      }),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});

describe("keyboard and focus", () => {
  test("a row change that removes the button with the focus gives the focus to the first-focus control of the new row", () => {
    const downloading = status({ phase: { kind: "downloading", done: 1, total: 2 } });
    const working = [{ room: "billing", member: "impl", state: "running" as const }];
    const first = show(downloading);
    act(() => button("Cancel").focus());
    first.rerender(status({ phase: { kind: "confirm", working: [] } }));
    expect(document.activeElement).toBe(button("Later"));
    cleanup();
    const second = show(downloading);
    act(() => button("Close").focus());
    second.rerender(status({ phase: { kind: "confirm", working } }));
    expect(document.activeElement).toBe(
      within(dialog()).getByRole("heading", { name: "Version 0.3.0" }),
    );
  });

  test("Escape closes the dialog, and the focus goes back to the opener", () => {
    render(<Harness status={status()} api={fakeApi()} startOpen={false} />);
    const opener = screen.getByRole("button", { name: "Version 0.3.0 is available" });
    act(() => opener.focus());
    fireEvent.click(opener);
    expect(document.activeElement).toBe(button("Close"));
    fireEvent.keyDown(dialog(), { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(opener);
  });

  test("Escape does not close the dialog while a call runs", async () => {
    const api = fakeApi();
    const call = deferred<void>();
    api.startUpdate.mockReturnValueOnce(call.promise);
    render(<Harness status={status()} api={api} />);
    fireEvent.click(button("Update and restart"));
    fireEvent.keyDown(dialog(), { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeNull();
    // A second click sends nothing while the first one runs.
    fireEvent.click(button("Update and restart…"));
    expect(api.startUpdate).toHaveBeenCalledTimes(1);
    await settle(() => call.resolve());
    fireEvent.keyDown(dialog(), { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("Tab and Shift+Tab stay in the dialog", () => {
    show(status());
    // The notes scroll, so they are the first stop of Tab.
    const first = within(dialog()).getByRole("region", { name: "Release notes" });
    const last = button("Close");
    act(() => last.focus());
    fireEvent.keyDown(last, { key: "Tab" });
    expect(document.activeElement).toBe(first);
    fireEvent.keyDown(first, { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(last);
  });

  test("the page behind the dialog is inert, and no element has an inline style", () => {
    const page = createRef<HTMLParagraphElement>();
    render(<p ref={page}>Page</p>);
    show(status({ phase: { kind: "confirm", working: [] } }));
    expect(page.current?.parentElement?.hasAttribute("inert")).toBe(true);
    expect(document.body.querySelectorAll("[style]")).toHaveLength(0);
  });
});
