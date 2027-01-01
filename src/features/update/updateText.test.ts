// The texts and the buttons of the updater (docs/design-updater.md, section
// 9.2). Each row of the table of section 9.2 has a test here; the tests of
// `UpdateDialog.test.tsx` show that the dialog renders this logic.

import { describe, expect, test } from "vitest";
import type { OpenPageReason } from "../../bindings/OpenPageReason";
import type { UpdateOffer } from "../../bindings/UpdateOffer";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import type { WorkingMember } from "../../bindings/WorkingMember";
import { systemOf, type UpdateFacts } from "./facts";
import {
  coverView,
  type DialogView,
  dialogView,
  firstFocus,
  lastCheckText,
  minorChanges,
  progressText,
  resultView,
  sidebarText,
} from "./updateText";

// Invented values.
const LINUX: UpdateFacts = {
  system: "linux",
  appName: "Test App",
  remote: "off",
  adHocSignature: false,
};
const MAC: UpdateFacts = { ...LINUX, system: "macos" };

const OFFER: UpdateOffer = {
  version: "0.3.0",
  date: "2027-01-15T10:00:00Z",
  notes: "Fixes a crash.\nAdds a switch.",
  action: { kind: "install" },
  skipped: false,
  path: null,
};

function status(change: Partial<UpdateStatus> = {}): UpdateStatus {
  return {
    currentVersion: "0.3.0-rc.1",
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

function openPage(reason: OpenPageReason, path: string | null = null): UpdateStatus {
  const offer = { ...OFFER, action: { kind: "open_page" as const, reason }, path };
  return status({ offer });
}

const WORKING: WorkingMember[] = [
  { room: "billing", member: "impl", state: "running" },
  { room: "docs", member: "rev", state: "needs_approval" },
];

function view(value: UpdateStatus, facts: UpdateFacts = LINUX): DialogView {
  const result = dialogView(value, facts);
  if (result === null) throw new Error("no dialog");
  return result;
}

/** Each text of the dialog in order, the paths as `path:<path>`. */
function texts(result: DialogView): string[] {
  const line = (item: DialogView["lines"][number]) =>
    item.kind === "text" ? item.text : `path:${item.path}`;
  return [
    ...result.lines.map(line),
    ...(result.working ?? []).map(
      (row) => `${row.member} in ${row.room}${row.waitsForApproval ? ", waits" : ""}`,
    ),
    ...result.after.map(line),
  ];
}

/** The labels of the buttons; the first button of the row in bold as `**label**`. */
function buttons(result: DialogView): string[] {
  return result.buttons.map((item) => (item.primary ? `**${item.label}**` : item.label));
}

describe("the rows of section 9.2", () => {
  test("Offer, Install: the version, the notes, and the three buttons", () => {
    const result = view(status());
    expect(result.row).toBe("offer_install");
    expect(result.title).toBe("Version 0.3.0");
    expect(result.notes).toBe("Fixes a crash.\nAdds a switch.");
    expect(result.date).not.toBeNull();
    // 0.3.0-rc.1 to 0.3.0: the same minor version, and not macOS.
    expect(texts(result)).toEqual([]);
    expect(buttons(result)).toEqual([
      "**Update and restart**",
      "Release page",
      "Skip this version",
      "Close",
    ]);
  });

  test("Offer, Install on macOS: the line of the folders", () => {
    expect(texts(view(status(), MAC))).toEqual([
      "After the update, macOS can ask again for access to your folders.",
    ]);
  });

  test("Offer, Install with a new minor version: Update the phone app too", () => {
    const result = view(status({ currentVersion: "0.2.4" }));
    expect(texts(result)).toEqual(["Update the phone app too."]);
    // A new patch version only: no line.
    expect(texts(view(status({ currentVersion: "0.3.0" }))).length).toBe(0);
  });

  test("Offer, Install, skipped: no Skip this version", () => {
    const result = view(status({ offer: { ...OFFER, skipped: true } }));
    expect(buttons(result)).toEqual(["**Update and restart**", "Release page", "Close"]);
  });

  test("Offer, DebPackage", () => {
    const result = view(openPage("deb_package"));
    expect(result.row).toBe("offer_deb_package");
    expect(texts(result)).toEqual(["Download the new package and install it with apt."]);
    expect(buttons(result)).toEqual(["**Open release page**", "Skip this version", "Close"]);
    expect(result.notes).toBeNull();
  });

  test("Offer, ReadOnlyPlace: the name of the app from app_info", () => {
    const result = view(openPage("read_only_place"), MAC);
    expect(texts(result)).toEqual([
      "The app runs from a place that it cannot change. Quit it, move Test App to the Applications folder, and start it there.",
    ]);
    expect(buttons(result)).toEqual(["**Open release page**", "Close"]);
  });

  test("Offer, NoWriteAccess: the path, and on macOS one more line", () => {
    const offer = openPage("no_write_access", "/Volumes/Apps/Test App.app");
    expect(texts(view(offer, MAC))).toEqual([
      "The app cannot change its own files in this place.",
      "path:/Volumes/Apps/Test App.app",
      "macOS does not let the app update itself here.",
    ]);
    expect(texts(view(openPage("no_write_access"), LINUX))).toEqual([
      "The app cannot change its own files in this place.",
    ]);
    expect(buttons(view(openPage("no_write_access")))).toEqual(["**Open release page**", "Close"]);
  });

  test("Offer, SharedPlace: the text and the path", () => {
    const result = view(openPage("shared_place", "/opt/shared/test-app.AppImage"));
    expect(result.row).toBe("offer_shared_place");
    expect(texts(result)).toEqual([
      "Other accounts on this computer can change the app in this place, so it does not update itself here. Move it to a folder that only you can change, or download the new version.",
      "path:/opt/shared/test-app.AppImage",
    ]);
    expect(buttons(result)).toEqual(["**Open release page**", "Close"]);
  });

  test("Offer, AppImageMissing: the path, then the text", () => {
    const offer = openPage("app_image_missing", "/home/someone/Apps/test.AppImage");
    expect(texts(view(offer))).toEqual([
      "path:/home/someone/Apps/test.AppImage",
      "Download the new version and replace this file.",
    ]);
    expect(buttons(view(openPage("app_image_missing")))).toEqual([
      "**Open release page**",
      "Close",
    ]);
  });

  test("Offer, UnknownPackage", () => {
    const result = view(openPage("unknown_package"));
    expect(texts(result)).toEqual([
      "The app does not know how it was installed, so it does not update itself. Download the new version from the release page.",
    ]);
    expect(buttons(result)).toEqual(["**Open release page**", "Close"]);
  });

  test("Offer with the switch off: no button that downloads, and the text of the switch", () => {
    const result = view(status({ autoCheck: false }));
    expect(texts(result)).toEqual([
      "Updates are off. Turn on “Check for updates” in the settings to update the app here.",
    ]);
    expect(buttons(result)).toEqual(["Release page", "Skip this version", "Close"]);
    const error = view(status({ autoCheck: false, error: "no" }));
    expect(buttons(error)).toEqual(["Release page", "Close"]);
    expect(texts(error)[1]).toMatch(/^Updates are off\./);
  });

  test("each reason has its own text", () => {
    const reasons: OpenPageReason[] = [
      "deb_package",
      "read_only_place",
      "no_write_access",
      "shared_place",
      "app_image_missing",
      "unknown_package",
    ];
    const seen = reasons.map((reason) => texts(view(openPage(reason))).join("|"));
    expect(new Set(seen).size).toBe(reasons.length);
    expect(seen.every((text) => text !== "")).toBe(true);
  });

  test("Downloading: the progress and Cancel", () => {
    const result = view(
      status({ phase: { kind: "downloading", done: 12_400_000, total: 90_000_000 } }),
    );
    expect(result.row).toBe("downloading");
    expect(texts(result)).toEqual(["Downloading 12 of 90 MB"]);
    expect(buttons(result)).toEqual(["Cancel", "Close"]);
    // With no total: the count only.
    const open = view(status({ phase: { kind: "downloading", done: 3_000_000, total: null } }));
    expect(texts(open)).toEqual(["Downloading 3 MB"]);
  });

  test("Confirm, no agent works", () => {
    const result = view(status({ phase: { kind: "confirm", working: [] } }));
    expect(result.row).toBe("confirm_idle");
    expect(texts(result)).toEqual(["The update is ready. The app restarts to install it."]);
    expect(buttons(result)).toEqual(["**Restart now**", "Later"]);
  });

  test("Confirm, agents work: the room and the name of each", () => {
    const result = view(status({ phase: { kind: "confirm", working: WORKING } }));
    expect(result.row).toBe("confirm_working");
    expect(texts(result)).toEqual([
      "The update is ready. These agents work now:",
      "impl in billing",
      "rev in docs",
      "If you restart now, their replies in progress are lost. The agents start this work again after the restart, and can do a part of it two times.",
    ]);
    expect(buttons(result)).toEqual(["**Restart when they finish**", "Restart now", "Cancel"]);
  });

  test("Confirm, remote access on: no Restart when they finish", () => {
    const remote: UpdateFacts = { ...LINUX, remote: "on" };
    const idle = view(status({ phase: { kind: "confirm", working: [] } }), remote);
    expect(idle.row).toBe("confirm_remote");
    expect(texts(idle)).toEqual([
      "The update is ready. The app restarts to install it.",
      "Remote access is on. After the restart, this computer can show a question, and the phone waits until someone answers it.",
    ]);
    expect(buttons(idle)).toEqual(["**Restart now**", "Later"]);
    const working = view(status({ phase: { kind: "confirm", working: WORKING } }), remote);
    expect(texts(working)).toEqual([
      "The update is ready. These agents work now:",
      "impl in billing",
      "rev in docs",
      "If you restart now, their replies in progress are lost. The agents start this work again after the restart, and can do a part of it two times.",
      "Remote access is on. After the restart, this computer can show a question, and the phone waits until someone answers it.",
    ]);
    expect(buttons(working)).toEqual(["**Restart now**", "Later"]);
  });

  test("Confirm, remote access on, macOS with the ad-hoc signature: the password sentence", () => {
    const facts: UpdateFacts = { ...MAC, remote: "on", adHocSignature: true };
    const result = view(status({ phase: { kind: "confirm", working: [] } }), facts);
    expect(texts(result)).toEqual([
      "The update is ready. The app restarts to install it.",
      "Remote access is on. After the restart, the phone cannot connect until somebody types the password at this computer.",
    ]);
    // The ad-hoc value counts only on macOS.
    const other = view(status({ phase: { kind: "confirm", working: [] } }), {
      ...LINUX,
      remote: "on",
      adHocSignature: true,
    });
    expect(texts(other)[1]).toMatch(/^Remote access is on\. After the restart, this computer can/);
  });

  test("Confirm, remote access unknown: the safe side, with its own sentence (issue #604)", () => {
    const unknown: UpdateFacts = { ...LINUX, remote: "unknown" };
    for (const working of [[], WORKING]) {
      const result = view(status({ phase: { kind: "confirm", working } }), unknown);
      expect(result.row).toBe("confirm_remote");
      expect(texts(result).at(-1)).toBe(
        "The app cannot tell if remote access is on. If it is on, after the restart this computer can show a question, and the phone waits until someone answers it.",
      );
      // No "Restart when they finish" unless remote access is known off.
      expect(buttons(result)).toEqual(["**Restart now**", "Later"]);
      expect(firstFocus(result)?.label).toBe("Later");
    }
    const adHoc = view(status({ phase: { kind: "confirm", working: [] } }), {
      ...MAC,
      remote: "unknown",
      adHocSignature: true,
    });
    expect(texts(adHoc).at(-1)).toBe(
      "The app cannot tell if remote access is on. If it is on, after the restart the phone cannot connect until somebody types the password at this computer.",
    );
    // Only a known "off" gives "Restart when they finish".
    const off = view(status({ phase: { kind: "confirm", working: WORKING } }), LINUX);
    expect(buttons(off)).toEqual(["**Restart when they finish**", "Restart now", "Cancel"]);
  });

  test("Waiting: the agents, waits for your approval where it is true", () => {
    const result = view(status({ phase: { kind: "waiting", working: WORKING } }));
    expect(result.row).toBe("waiting");
    expect(texts(result)).toEqual([
      "New turns wait. The app restarts when these agents finish:",
      "impl in billing",
      "rev in docs, waits",
      "Messages between agents wait for the moderator until the restart.",
    ]);
    // No button in bold: Enter must not restart or cancel.
    expect(buttons(result)).toEqual(["Restart now", "Cancel", "Close"]);
  });

  test("Installing: the page, no dialog", () => {
    const value = status({ phase: { kind: "installing" } });
    expect(dialogView(value, LINUX)).toBeNull();
    expect(coverView(value)).toEqual({
      kind: "installing",
      text: "Installing. The app restarts by itself.",
    });
  });

  test("Broken: the path of the earlier app from previousApp, never from the text", () => {
    const phase = {
      kind: "broken" as const,
      text: "the earlier app is at /a/path/in/the/text.app",
      previousApp: "/Applications/Test App.app",
    };
    const value = status({ phase });
    expect(dialogView(value, MAC)).toBeNull();
    expect(coverView(value)).toEqual({
      kind: "broken",
      text: "The update failed, and the app could not be put back. Your data is safe.",
      path: "/Applications/Test App.app",
      quit: "Quit the app. Then install the new version from the release page.",
    });
    // With no previousApp, no path: the text is for the log only.
    const noPath = status({
      phase: { kind: "broken", text: "the earlier app is at /x.app", previousApp: null },
    });
    expect(coverView(noPath)).toMatchObject({ path: null });
  });

  test("Error: the text of the core, Try again and Release page", () => {
    const result = view(status({ error: "the signature does not match." }));
    expect(result.row).toBe("error");
    expect(texts(result)).toEqual([
      "The update failed: the signature does not match. The app did not change.",
    ]);
    expect(buttons(result)).toEqual(["**Try again**", "Release page", "Close"]);
    // Close removes the error in the core.
    expect(result.buttons.at(-1)?.action).toBe("dismiss");
    // With no offer to install, no Try again.
    expect(buttons(view(status({ error: "no", offer: null })))).toEqual(["Release page", "Close"]);
  });
});

describe("the other places of section 9.1", () => {
  test("the sidebar line: an offer that is not skipped, and the progress", () => {
    expect(sidebarText(null)).toBeNull();
    expect(sidebarText(status())).toBe("Version 0.3.0 is available");
    expect(sidebarText(status({ offer: { ...OFFER, skipped: true } }))).toBeNull();
    expect(sidebarText(status({ offer: null }))).toBeNull();
    expect(
      sidebarText(status({ phase: { kind: "downloading", done: 1_000_000, total: 2_000_000 } })),
    ).toBe("Downloading 1 of 2 MB");
    expect(sidebarText(status({ phase: { kind: "confirm", working: [] } }))).toBe(
      "The update is ready",
    );
    expect(sidebarText(status({ phase: { kind: "waiting", working: WORKING } }))).toBe(
      "The app restarts when the agents finish",
    );
    expect(sidebarText(status({ phase: { kind: "installing" } }))).toBeNull();
  });

  test("the line after a restart", () => {
    expect(resultView(status())).toBeNull();
    expect(
      resultView(status({ lastInstall: { kind: "updated", from: "0.2.0", to: "0.3.0" } })),
    ).toEqual({ kind: "updated", text: "Updated to 0.3.0" });
    expect(
      resultView(
        status({ lastInstall: { kind: "failed", from: "0.2.0", to: "0.3.0", text: "no space" } }),
      ),
    ).toEqual({ kind: "failed", text: "The update to 0.3.0 failed", error: "no space" });
  });

  test("the last check: the time and the result", () => {
    const at = () => "10:00";
    expect(lastCheckText(status({ offer: null }), at)).toBe("No check yet in this run of the app.");
    expect(lastCheckText(status({ offer: null, lastCheck: { at: 1, ok: true } }), at)).toBe(
      "Last check: 10:00. This is the newest version.",
    );
    expect(lastCheckText(status({ lastCheck: { at: 1, ok: false } }), at)).toBe(
      "The last check failed (10:00).",
    );
    expect(lastCheckText(status({ phase: { kind: "checking" } }), at)).toBe("Checking…");
  });
});

describe("the helpers", () => {
  test("progress text rounds down the count and up the total", () => {
    expect(progressText(0, 90_000_000)).toBe("Downloading 0 of 90 MB");
    expect(progressText(90_000_000, 89_500_000)).toBe("Downloading 90 of 90 MB");
    expect(progressText(500, 400)).toBe("Downloading 0 of 1 MB");
  });

  test("the minor version: a pre-release part does not count", () => {
    expect(minorChanges("0.2.4", "0.3.0")).toBe(true);
    expect(minorChanges("0.3.0-rc.1", "0.3.0")).toBe(false);
    expect(minorChanges("0.3.1", "0.3.4")).toBe(false);
    expect(minorChanges("1.9.0", "2.0.0")).toBe(true);
    expect(minorChanges("not a version", "0.3.0")).toBe(false);
  });

  test("the system: the field of the core; with no status, other", () => {
    expect(systemOf(status({ system: "windows" }))).toBe("windows");
    expect(systemOf(status())).toBe("linux");
    expect(systemOf(null)).toBe("other");
  });
});

describe("the first focus (section 9.2)", () => {
  /** The label of the control with the first focus; `title` for the title of the dialog. */
  function focus(value: UpdateStatus, facts: UpdateFacts = LINUX): string {
    return firstFocus(view(value, facts))?.label ?? "title";
  }

  test("never a button that downloads, installs or restarts", () => {
    // The offer: Close, not Update and restart.
    expect(focus(status())).toBe("Close");
    // The error: the title. Try again downloads, and Close removes the error in the core.
    expect(focus(status({ error: "no" }))).toBe("title");
    expect(focus(status({ error: "no", autoCheck: false }))).toBe("title");
    // Confirm with no agent, and with remote access on: Later, not Restart now.
    expect(focus(status({ phase: { kind: "confirm", working: [] } }))).toBe("Later");
    const remote: UpdateFacts = { ...LINUX, remote: "on" };
    expect(focus(status({ phase: { kind: "confirm", working: WORKING } }), remote)).toBe("Later");
    // Confirm with agents at work: no Later and no Close, so the title.
    expect(focus(status({ phase: { kind: "confirm", working: WORKING } }))).toBe("title");
    // Waiting and Downloading: Close.
    expect(focus(status({ phase: { kind: "waiting", working: WORKING } }))).toBe("Close");
    expect(focus(status({ phase: { kind: "downloading", done: 1, total: 2 } }))).toBe("Close");
  });

  test("a safe first button keeps the focus: Open release page", () => {
    expect(focus(openPage("shared_place"))).toBe("Open release page");
  });
});
