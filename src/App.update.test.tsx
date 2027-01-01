// The updater in the shell (docs/design-updater.md, section 9.1): the state
// of the core reaches the sidebar line, the dialog, the line after a
// restart, the settings group and the page of `Installing`. The calls go to
// the update API that the app gets.

import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import type { RemoteAccessView } from "./bindings/RemoteAccessView";
import type { RemoteState } from "./bindings/RemoteState";
import type { UpdateStatus } from "./bindings/UpdateStatus";
import type { UpdateApi } from "./features/update/api";
import { FakeCore, INFO, UPDATE_STATUS } from "./state/fakeCore";
import { flushPromises, provider } from "./state/testing";
import { failOnConsoleErrors, settle } from "./state/testingDom";

failOnConsoleErrors();

/**
 * The answer of `get_remote_access`, which the shell reads through the
 * transport for the dialog "Update" (design-updater 7.6; phone issue 2.2).
 */
let remoteState: RemoteState = { kind: "off" };
/** `get_remote_access` fails: the shell then does not know the state. */
let remoteFails = false;

function remoteView(): RemoteAccessView {
  return {
    state: remoteState,
    checked: true,
    systemWarning: null,
    startAtLogin: false,
    startAtLoginUnknown: false,
    stayAwake: "while_agents_work",
    ownRelay: null,
    phones: [],
    pairing: null,
  };
}

beforeEach(() => {
  remoteState = { kind: "off" };
  remoteFails = false;
  mockIPC((command) => {
    if (command !== "get_remote_access") return undefined;
    if (remoteFails) throw { kind: "internal", message: "no answer" };
    return remoteView();
  });
});

afterEach(async () => {
  cleanup();
  await flushPromises();
  clearMocks();
});

const OFFERED: UpdateStatus = {
  ...UPDATE_STATUS,
  configured: true,
  currentVersion: "1.2.3",
  offer: {
    version: "1.3.0",
    date: null,
    notes: null,
    action: { kind: "install" },
    skipped: false,
    path: null,
  },
};

function fakeApi() {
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

async function start(): Promise<{ core: FakeCore; api: ReturnType<typeof fakeApi> }> {
  const core = new FakeCore();
  const api = fakeApi();
  render(<App api={core.api} updateApi={api} />);
  await settle(() => core.listen());
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a")]);
    core.resolve("listRooms", []);
  });
  return { core, api };
}

async function changed(core: FakeCore, status: UpdateStatus): Promise<void> {
  await settle(() => core.emit({ name: "update://changed", payload: status }));
}

/** The column of the sidebar: the list of rooms, and below it the line of the updater. */
function sidebar(): HTMLElement {
  const column = screen.getByRole("navigation", { name: "Rooms" }).parentElement;
  if (column === null) throw new Error("no sidebar column");
  return column;
}

describe("the updater in the app", () => {
  test("an offer shows the sidebar line, and the line opens the dialog", async () => {
    const { core, api } = await start();
    expect(within(sidebar()).queryByRole("button", { name: /is available/ })).toBeNull();
    await changed(core, OFFERED);
    const line = within(sidebar()).getByRole("button", { name: "Version 1.3.0 is available" });
    // The line is outside the scrolling list of rooms (section 9.1).
    expect(screen.getByRole("navigation", { name: "Rooms" }).contains(line)).toBe(false);
    fireEvent.click(line);
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByRole("heading", { name: "Version 1.3.0" })).toBeTruthy();
    await settle(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: "Update and restart" })),
    );
    expect(api.startUpdate).toHaveBeenCalledTimes(1);
    // The core gives the progress: the dialog and the line show it.
    await changed(core, {
      ...OFFERED,
      phase: { kind: "downloading", done: 5_000_000, total: 10_000_000 },
    });
    expect(within(screen.getByRole("dialog")).getByText("Downloading 5 of 10 MB")).toBeTruthy();
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(within(sidebar()).getByRole("button", { name: "Downloading 5 of 10 MB" })).toBeTruthy();
  });

  test("the end of the download opens the dialog by itself", async () => {
    const { core } = await start();
    await changed(core, { ...OFFERED, phase: { kind: "downloading", done: 1, total: 2 } });
    expect(screen.queryByRole("dialog")).toBeNull();
    await changed(core, { ...OFFERED, phase: { kind: "confirm", working: [] } });
    const dialog = screen.getByRole("dialog");
    expect(
      within(dialog).getByText("The update is ready. The app restarts to install it."),
    ).toBeTruthy();
  });

  test("the dialog that opens by itself never puts the focus on a restart button", async () => {
    const { core } = await start();
    const working = [{ room: "billing", member: "impl", state: "running" as const }];
    for (const [list, expected] of [
      [[], "Later"],
      [working, "Version 1.3.0"],
    ] as const) {
      // The user types in a field of the window.
      const field = document.createElement("textarea");
      document.body.appendChild(field);
      field.focus();
      await changed(core, { ...OFFERED, phase: { kind: "downloading", done: 1, total: 2 } });
      await changed(core, { ...OFFERED, phase: { kind: "confirm", working: [...list] } });
      const dialog = screen.getByRole("dialog");
      const focused = document.activeElement;
      expect(dialog.contains(focused)).toBe(true);
      expect(focused?.textContent).toBe(expected);
      expect(focused?.textContent).not.toMatch(/Restart/);
      fireEvent.keyDown(dialog, { key: "Escape" });
      await changed(core, OFFERED);
      field.remove();
    }
  });

  test("the state of remote access reaches the dialog: only a known off gives Restart when they finish", async () => {
    // The lines of `App.tsx` that pass the state of remote access and the
    // ad-hoc fact of the core to the dialog (design-updater 7.6 and 9.2;
    // issue #604).
    const working = [{ room: "billing", member: "impl", state: "running" as const }];
    for (const [state, fails, whenIdle, sentence] of [
      [{ kind: "off" }, false, true, null],
      [{ kind: "failed", reason: { kind: "no_relay" } }, false, true, null],
      [{ kind: "on" }, false, false, /^Remote access is on\. After the restart, the phone cannot/],
      [{ kind: "starting" }, false, false, /^Remote access is on\./],
      [
        { kind: "off" },
        true,
        false,
        /^The app cannot tell if remote access is on\. If it is on, after the restart the phone cannot/,
      ],
    ] as const) {
      remoteState = state;
      remoteFails = fails;
      const { core } = await start();
      // The end of the download opens the dialog. The core says: macOS with
      // the ad-hoc signature.
      const mac: UpdateStatus = { ...OFFERED, system: "macos", adHocSignature: true };
      await changed(core, { ...mac, phase: { kind: "downloading", done: 1, total: 2 } });
      await changed(core, { ...mac, phase: { kind: "confirm", working } });
      const dialog = screen.getByRole("dialog");
      expect(within(dialog).getByRole("button", { name: "Restart now" })).toBeTruthy();
      expect(
        within(dialog).queryByRole("button", { name: "Restart when they finish" }) !== null,
        `${state.kind}, fails: ${fails}`,
      ).toBe(whenIdle);
      if (sentence !== null) expect(within(dialog).getByText(sentence)).toBeTruthy();
      cleanup();
      await flushPromises();
    }
  });

  test("Installing covers the window: no sidebar, no header, no button", async () => {
    const { core } = await start();
    await changed(core, { ...OFFERED, phase: { kind: "installing" } });
    expect(screen.getByText("Installing. The app restarts by itself.")).toBeTruthy();
    expect(screen.queryByRole("navigation")).toBeNull();
    expect(screen.queryAllByRole("button")).toHaveLength(0);
  });

  test("the line after a restart, and Close", async () => {
    const { core, api } = await start();
    await changed(core, {
      ...OFFERED,
      lastInstall: { kind: "updated", from: "1.2.2", to: "1.2.3" },
    });
    const line = screen.getByRole("status");
    expect(line.textContent).toContain("Updated to 1.2.3");
    await settle(() => fireEvent.click(within(line).getByRole("button", { name: "Close" })));
    expect(api.dismissUpdateResult).toHaveBeenCalledTimes(1);
  });

  test("the settings page has the group Updates with the state of the core", async () => {
    const { core, api } = await start();
    await changed(core, OFFERED);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
    const group = screen.getByRole("group", { name: "Updates" });
    await settle(() =>
      fireEvent.click(within(group).getByRole("checkbox", { name: "Check for updates" })),
    );
    expect(api.setUpdateSettings).toHaveBeenCalledWith(false);
    fireEvent.click(within(group).getByRole("button", { name: "Show update" }));
    expect(
      within(screen.getByRole("dialog")).getByRole("heading", { name: "Version 1.3.0" }),
    ).toBeTruthy();
  });
});
