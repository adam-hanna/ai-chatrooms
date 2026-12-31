// The settings group "Remote access" of the desktop (docs/design-phone.md,
// sections 8, 9.1, 9.4, 10, 13, 18 and 19.3; phone issue 2.2). Each state of
// `RemoteAccessView` has a test. Each name, key and pairing text here is
// invented.

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { PairedPhone } from "../../bindings/PairedPhone";
import type { Reason } from "../../bindings/Reason";
import type { RemoteAccessChange } from "../../bindings/RemoteAccessChange";
import type { RemoteAccessView } from "../../bindings/RemoteAccessView";
import type { UpdateSystem } from "../../bindings/UpdateSystem";
import { CoreError } from "../../core/errors";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { CHANGED_ELSEWHERE, USE_NEW_VALUES } from "../settings/ChangedLine";
import type { RemoteApi } from "./api";
import { keptView, outcomeKind, RemoteAccessGroup } from "./RemoteAccessGroup";
import {
  ADDRESS_TEXT,
  ASKING_TEXT,
  failedText,
  LOGIN_UNKNOWN_TEXT,
  LOGIN_WHILE_OFF_TEXT,
  LOOKUP_TEXT,
  LOST_PHONE_TEXT,
  OWN_RELAY_TEXT,
  PAIRED_PHONE_TEXT,
  PASSWORD_TEXT,
  previewText,
  QUESTION_OPEN_TEXT,
  RELAY_TEXT,
  SETTINGS_LATER_TEXT,
  STARTING_TEXT,
  TURN_OFF_TEXT,
} from "./remoteText";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

/** An invented pairing text: no real key, secret or computer. */
const PAIRING_TEXT = `aichatrooms-pair:1?id=${"0".repeat(64)}&s=${"f".repeat(64)}&n=Test%20Computer`;

const NOW = 1_800_000_000_000;

/** Off, with a settings file that the core did not check in this run. */
const OFF: RemoteAccessView = {
  state: { kind: "off" },
  checked: false,
  systemWarning: null,
  startAtLogin: false,
  startAtLoginUnknown: false,
  stayAwake: "while_agents_work",
  ownRelay: null,
  phones: [],
  pairing: null,
};

const ON: RemoteAccessView = { ...OFF, state: { kind: "on" }, checked: true };

/** An invented warning of the core for Windows and Linux (issue #598). */
const SYSTEM_WARNING = "On this system, a test program can turn on remote access.";

const PHONE: PairedPhone = {
  key: "a1b2c3d4",
  name: "Test Phone A",
  pairedAt: NOW - 86_400_000,
  lastSeen: NOW - 60_000,
  connected: true,
  confirmed: true,
};

function showing(text = PAIRING_TEXT): RemoteAccessView {
  return { ...ON, pairing: { text, endsAt: NOW + 270_000, step: { kind: "show_code" } } };
}

/** A fake core: `current` is the state, `emit` is `remote://changed`. */
function fakeCore(initial: RemoteAccessView, system: UpdateSystem | Error = "macos") {
  let current = initial;
  const listeners = new Set<() => void>();
  const answer = () => Promise.resolve(current);
  const api = {
    getRemoteAccess: vi.fn(answer),
    setRemoteAccess: vi.fn((_change: RemoteAccessChange): Promise<unknown> => answer()),
    beginPairing: vi.fn((): Promise<unknown> => answer()),
    cancelPairing: vi.fn((): Promise<unknown> => answer()),
    revokePhone: vi.fn((_key: string): Promise<unknown> => answer()),
    getSystem: vi.fn(() =>
      system instanceof Error ? Promise.reject(system) : Promise.resolve(system),
    ),
    listen: vi.fn((changed: () => void) => {
      listeners.add(changed);
      return Promise.resolve(() => {
        listeners.delete(changed);
      });
    }),
  } satisfies RemoteApi;
  return {
    api,
    set(view: RemoteAccessView) {
      current = view;
    },
    async emit(view: RemoteAccessView) {
      current = view;
      await settle(() => {
        for (const listener of listeners) listener();
      });
    },
    listeners,
  };
}

/** A clock that the test moves: `tick` runs the timer of the group. */
function testClock() {
  let time = NOW;
  let tick: (() => void) | null = null;
  return {
    now: () => time,
    every: (_ms: number, next: () => void) => {
      tick = next;
      return () => {
        tick = null;
      };
    },
    async move(ms: number) {
      time += ms;
      await settle(() => tick?.());
    },
  };
}

async function show(core: ReturnType<typeof fakeCore>, clock = testClock()) {
  const view = render(
    <RemoteAccessGroup
      api={core.api}
      now={clock.now}
      every={clock.every}
      formatTime={(at) => `time ${at}`}
    />,
  );
  await settle();
  const group = () => screen.getByRole("group", { name: "Remote access" });
  const toggle = () =>
    within(group()).getByRole<HTMLInputElement>("switch", { name: "Remote access" });
  return { ...view, group, toggle };
}

describe("each state of the switch", () => {
  test("off: the switch is off, the texts of 19.3 and 18 show, and Turn on sends turn_on", async () => {
    const core = fakeCore(OFF);
    const { group, toggle } = await show(core);
    expect(toggle().checked).toBe(false);
    expect(within(group()).getByText("Off")).toBeTruthy();
    for (const text of [
      PAIRED_PHONE_TEXT,
      RELAY_TEXT,
      ADDRESS_TEXT,
      LOST_PHONE_TEXT,
      previewText(null),
    ]) {
      expect(within(group()).getByText(text)).toBeTruthy();
    }
    // macOS: no warning in the view; the question of the local network.
    expect(within(group()).queryByText(/^On this system/)).toBeNull();
    expect(within(group()).getByText(/^macOS can ask if the app may find devices/)).toBeTruthy();
    // Off at the start: no phone and no "Start at login" (design 9.1, 13.2).
    expect(
      within(group()).getByText("The list of paired phones shows when remote access is on."),
    ).toBeTruthy();
    expect(within(group()).queryByRole("checkbox", { name: "Start at login" })).toBeNull();
    expect(within(group()).queryByRole("button", { name: "Pair a phone" })).toBeNull();
    // A file that is not checked: the view holds default values, not the
    // stored ones (design 9.1, issue #599).
    expect(within(group()).getByText(SETTINGS_LATER_TEXT)).toBeTruthy();
    expect(within(group()).queryByLabelText("Keep the computer awake")).toBeNull();
    expect(within(group()).queryByLabelText("Own relay")).toBeNull();
    await settle(() => fireEvent.click(toggle()));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "turn_on" });
  });

  test("starting: the switch is on with the text of design 9.4", async () => {
    const { group, toggle } = await show(fakeCore({ ...OFF, state: { kind: "starting" } }));
    expect(toggle().checked).toBe(true);
    expect(within(group()).getByText("Starting…").closest("p")?.textContent).toBe(
      `Starting… ${STARTING_TEXT}`,
    );
    expect(STARTING_TEXT).toBe("Your computer can ask for your permission to use the key.");
    expect(within(group()).getByText(SETTINGS_LATER_TEXT)).toBeTruthy();
  });

  test("starting: the switch sends turn_off", async () => {
    const core = fakeCore({ ...OFF, state: { kind: "starting" } });
    const { toggle } = await show(core);
    expect(toggle().getAttribute("aria-disabled")).toBe("false");
    await settle(() => fireEvent.click(toggle()));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "turn_off" });
  });

  test("a Turn off while a Turn on waits: Turn off goes at once, and the conflict of the Turn on is a status", async () => {
    const core = fakeCore(OFF);
    const turnOn = deferred<unknown>();
    core.api.setRemoteAccess.mockImplementation((change) => {
      if (change.kind === "turn_on") return turnOn.promise;
      core.set(OFF);
      return Promise.resolve();
    });
    const { group, toggle } = await show(core);
    await settle(() => fireEvent.click(toggle()));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "turn_on" });
    // The question of the OS: the state is still off, and a click sends nothing.
    expect(toggle().getAttribute("aria-disabled")).toBe("true");
    await settle(() => fireEvent.click(toggle()));
    expect(core.api.setRemoteAccess).toHaveBeenCalledTimes(1);
    // The key store: the core says `starting`, and the switch turns off.
    await core.emit({ ...OFF, state: { kind: "starting" } });
    expect(toggle().checked).toBe(true);
    expect(toggle().getAttribute("aria-disabled")).toBe("false");
    await settle(() => fireEvent.click(toggle()));
    expect(core.api.setRemoteAccess).toHaveBeenLastCalledWith({ kind: "turn_off" });
    expect(core.api.setRemoteAccess).toHaveBeenCalledTimes(2);
    expect(toggle().checked).toBe(false);
    // The overtaken Turn on answers `conflict`: a status, not an error.
    const text = "Remote access stays off: it was turned off while it turned on.";
    await settle(() => turnOn.reject(new CoreError("conflict", text)));
    const line = within(group()).getByText(text);
    expect(line.getAttribute("role")).toBe("status");
    expect(line.className).not.toContain("field-error");
    expect(within(group()).queryByRole("alert")).toBeNull();
    expect(toggle().checked).toBe(false);
  });

  test("Try again in failed waits: Turn off stays active and sends turn_off", async () => {
    const reason: Reason = { kind: "key_store_refused" };
    const core = fakeCore({ ...OFF, state: { kind: "failed", reason } });
    const turnOn = deferred<unknown>();
    core.api.setRemoteAccess.mockImplementation((change) =>
      change.kind === "turn_on" ? turnOn.promise : Promise.resolve(),
    );
    const { group } = await show(core);
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Try again" })));
    const off = within(group()).getByRole("button", { name: "Turn off" });
    expect(off.getAttribute("aria-disabled")).toBe("false");
    await settle(() => fireEvent.click(off));
    expect(core.api.setRemoteAccess).toHaveBeenLastCalledWith({ kind: "turn_off" });
    await settle(() => turnOn.resolve(undefined));
  });

  test("on: the switch is on, Pair a phone and Start at login show", async () => {
    const core = fakeCore({ ...ON, phones: [PHONE] });
    const { group, toggle } = await show(core);
    expect(toggle().checked).toBe(true);
    expect(within(group()).getByText("On")).toBeTruthy();
    expect(within(group()).getByRole("button", { name: "Pair a phone" })).toBeTruthy();
    const login = within(group()).getByRole<HTMLInputElement>("checkbox", {
      name: "Start at login",
    });
    expect(login.checked).toBe(false);
    await settle(() => fireEvent.click(login));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "start_at_login", on: true });
  });

  test("Start at login shows what the OS says: off while the app wrote on (issue #624)", async () => {
    const core = fakeCore({ ...ON, startAtLogin: false });
    const { group } = await show(core);
    const login = within(group()).getByRole<HTMLInputElement>("checkbox", {
      name: "Start at login",
    });
    expect(login.checked).toBe(false);
    expect(within(group()).queryByText(LOGIN_UNKNOWN_TEXT)).toBeNull();
  });

  test("the OS cannot answer: the page says so, and the switch still works (issue #624)", async () => {
    const core = fakeCore({ ...ON, startAtLogin: true, startAtLoginUnknown: true });
    const { group } = await show(core);
    expect(within(group()).getByText(LOGIN_UNKNOWN_TEXT)).toBeTruthy();
    const login = within(group()).getByRole<HTMLInputElement>("checkbox", {
      name: "Start at login",
    });
    expect(login.checked).toBe(true);
    expect(login.getAttribute("aria-disabled")).toBe("false");
    await settle(() => fireEvent.click(login));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "start_at_login", on: false });
  });

  test("off while the OS still has the login item: the switch shows, to remove it (issue #624)", async () => {
    const core = fakeCore({ ...OFF, checked: true, startAtLogin: true });
    const { group } = await show(core);
    expect(within(group()).getByText(LOGIN_WHILE_OFF_TEXT)).toBeTruthy();
    const login = within(group()).getByRole<HTMLInputElement>("checkbox", {
      name: "Start at login",
    });
    expect(login.checked).toBe(true);
    await settle(() => fireEvent.click(login));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "start_at_login", on: false });
  });

  test("after remote://changed the page reads again and shows what the OS says now (issue #624)", async () => {
    const core = fakeCore({ ...ON, startAtLogin: true });
    const { group } = await show(core);
    const login = () =>
      within(group()).getByRole<HTMLInputElement>("checkbox", { name: "Start at login" });
    expect(login().checked).toBe(true);
    const reads = core.api.getRemoteAccess.mock.calls.length;
    await core.emit({ ...ON, startAtLogin: false });
    expect(core.api.getRemoteAccess.mock.calls.length).toBe(reads + 1);
    expect(login().checked).toBe(false);
  });

  test("the first read starts only when the listen call ends (the rule of events.rs)", async () => {
    for (const listenFails of [false, true]) {
      const core = fakeCore(ON);
      const listening = deferred<() => void>();
      core.api.listen.mockImplementationOnce(() => listening.promise);
      const clock = testClock();
      const view = render(
        <RemoteAccessGroup
          api={core.api}
          now={clock.now}
          every={clock.every}
          formatTime={(at) => `time ${at}`}
        />,
      );
      await settle();
      expect(core.api.getRemoteAccess).not.toHaveBeenCalled();
      await settle(() => {
        if (listenFails) listening.reject(new Error("no events"));
        else listening.resolve(() => undefined);
      });
      expect(core.api.getRemoteAccess).toHaveBeenCalledTimes(1);
      view.unmount();
    }
  });

  test("off with no answer of the OS: no switch (issue #624)", async () => {
    const core = fakeCore({
      ...OFF,
      checked: true,
      startAtLogin: true,
      startAtLoginUnknown: true,
    });
    const { group } = await show(core);
    expect(within(group()).queryByRole("checkbox", { name: "Start at login" })).toBeNull();
  });

  test("a Turn off that takes a moment shows the switch on and Turning off… until the core says off", async () => {
    const core = fakeCore(ON);
    const answer = deferred<unknown>();
    core.api.setRemoteAccess.mockImplementation(() => answer.promise);
    const { group, toggle } = await show(core);
    await settle(() => fireEvent.click(toggle()));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "turn_off" });
    expect(toggle().checked).toBe(true);
    expect(within(group()).getByText("Turning off…")).toBeTruthy();
    // A second click while the call is open sends nothing.
    await settle(() => fireEvent.click(toggle()));
    expect(core.api.setRemoteAccess).toHaveBeenCalledTimes(1);
    core.set(OFF);
    await settle(() => answer.resolve(OFF));
    expect(toggle().checked).toBe(false);
    expect(within(group()).getByText("Off")).toBeTruthy();
  });

  const REASONS: Reason["kind"][] = [
    "settings_changed",
    "key_store_refused",
    "key_store_locked",
    "key_store_failed",
    "no_key_store",
    "key_unreadable",
    "no_relay",
    "endpoint_failed",
  ];

  test.each(REASONS)(
    "failed { %s }: Turn off sends turn_off, so the next start stays off",
    async (kind) => {
      const reason = { kind } as Reason;
      const core = fakeCore({ ...OFF, state: { kind: "failed", reason } });
      core.api.setRemoteAccess.mockImplementation(() => {
        core.set(OFF);
        return Promise.resolve();
      });
      const { group, toggle } = await show(core);
      expect(within(group()).getByText(TURN_OFF_TEXT)).toBeTruthy();
      await settle(() =>
        fireEvent.click(within(group()).getByRole("button", { name: "Turn off" })),
      );
      expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "turn_off" });
      expect(core.api.setRemoteAccess).toHaveBeenCalledTimes(1);
      expect(within(group()).getByText("Off")).toBeTruthy();
      expect(toggle().checked).toBe(false);
    },
  );

  test.each(REASONS)(
    "failed { %s }: the switch is off with the sentence of the reason",
    async (kind) => {
      const reason = { kind } as Reason;
      const core = fakeCore({ ...OFF, state: { kind: "failed", reason } });
      const { group, toggle } = await show(core);
      expect(toggle().checked).toBe(false);
      expect(within(group()).getByText(failedText(reason))).toBeTruthy();
      const tryAgain = within(group()).queryByRole("button", { name: "Try again" });
      if (kind === "settings_changed" || kind === "key_unreadable") {
        // Only "Reset remote access" helps.
        expect(tryAgain).toBeNull();
      } else {
        expect(tryAgain).not.toBeNull();
        await settle(() => fireEvent.click(tryAgain as HTMLElement));
        expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "turn_on" });
      }
    },
  );

  test("failed { endpoint_failed } never says that the app stops", () => {
    const text = failedText({ kind: "endpoint_failed" });
    expect(text).toBe("Remote access did not start. The log of the app has the cause.");
    expect(text).not.toMatch(/stop|clos|quit/i);
  });

  test("failed with a reason that this build does not know shows a general true sentence", async () => {
    const reason = { kind: "off_mark_stays" } as unknown as Reason;
    const { group } = await show(fakeCore({ ...OFF, state: { kind: "failed", reason } }));
    expect(
      within(group()).getByText(
        "Remote access does not work now. The log of the app has the cause.",
      ),
    ).toBeTruthy();
    expect(within(group()).getByRole("button", { name: "Try again" })).toBeTruthy();
  });

  test("a read that fails shows its error and Read again reads again", async () => {
    const core = fakeCore(OFF);
    core.api.getRemoteAccess.mockRejectedValueOnce(new CoreError("internal", "no answer"));
    const { group } = await show(core);
    expect(within(group()).getByRole("alert").textContent).toBe(
      "The state of remote access was not read: no answer",
    );
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Read again" })),
    );
    expect(within(group()).getByRole("switch")).toBeTruthy();
  });

  test("a read that fails still offers Turn off", async () => {
    const core = fakeCore(OFF);
    core.api.getRemoteAccess.mockRejectedValueOnce(new CoreError("internal", "no answer"));
    const { group } = await show(core);
    expect(within(group()).getByText(TURN_OFF_TEXT)).toBeTruthy();
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Turn off" })));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "turn_off" });
  });

  test("failed { no_relay }: the own relay shows, so that the user can change it", async () => {
    const view: RemoteAccessView = {
      ...OFF,
      checked: true,
      ownRelay: "https://relay.example.test",
      state: { kind: "failed", reason: { kind: "no_relay" } },
    };
    const { group } = await show(fakeCore(view));
    expect(within(group()).getByLabelText<HTMLInputElement>("Own relay").value).toBe(
      "https://relay.example.test",
    );
    expect(within(group()).queryByText(SETTINGS_LATER_TEXT)).toBeNull();
    expect(failedText({ kind: "no_relay" })).toContain("Change it under Own relay");
  });

  test("the preview text names the public relays only when no own relay is set", async () => {
    const { group } = await show(fakeCore({ ...ON, ownRelay: "https://relay.example.test" }));
    expect(within(group()).getByText(previewText("https://relay.example.test"))).toBeTruthy();
    expect(previewText("https://relay.example.test")).not.toContain("public relays");
    expect(previewText(null)).toContain("With no own relay, it uses the free public relays");
  });
});

describe("the warning of 19.3 for Windows and Linux", () => {
  test.each(["windows", "linux", "macos"] as const)(
    "%s: the page shows the warning of the view, word for word, before the lost phone text",
    async (system) => {
      const { group } = await show(fakeCore({ ...OFF, systemWarning: SYSTEM_WARNING }, system));
      const items = within(group())
        .getAllByRole("listitem")
        .map((item) => item.textContent);
      const at = items.indexOf(SYSTEM_WARNING);
      expect(at).toBeGreaterThan(-1);
      expect(items[at + 1]).toBe(LOST_PHONE_TEXT);
      expect(within(group()).getByText(SYSTEM_WARNING).className).toBe("remote-system-text");
    },
  );

  test("a view with no warning shows none, also when the system is not known", async () => {
    const { group } = await show(fakeCore(OFF, new CoreError("internal", "no status")));
    expect(within(group()).queryByText(/^On this system/)).toBeNull();
    expect(within(group()).getByText(LOST_PHONE_TEXT)).toBeTruthy();
  });
});

describe("checked: the settings file and the two controls (issue #599)", () => {
  test("no settings file: off shows both controls, and a change of the own relay is sent", async () => {
    const core = fakeCore({ ...OFF, checked: true });
    const { group } = await show(core);
    expect(within(group()).queryByText(SETTINGS_LATER_TEXT)).toBeNull();
    expect(within(group()).getByLabelText("Keep the computer awake")).toBeTruthy();
    const input = within(group()).getByLabelText<HTMLInputElement>("Own relay");
    fireEvent.change(input, { target: { value: "https://relay.example.test" } });
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Save" })));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({
      kind: "own_relay",
      url: "https://relay.example.test",
    });
  });

  test("on with a file that is not checked: no control and the sentence why", async () => {
    const { group } = await show(fakeCore({ ...ON, checked: false }));
    expect(within(group()).getByText(SETTINGS_LATER_TEXT)).toBeTruthy();
    expect(within(group()).queryByLabelText("Keep the computer awake")).toBeNull();
    expect(within(group()).queryByLabelText("Own relay")).toBeNull();
  });

  test("the sentence about the lookup service shows next to Own relay", async () => {
    const { group } = await show(fakeCore(ON));
    const hint = within(group()).getByText(OWN_RELAY_TEXT, { exact: false });
    expect(hint.textContent).toBe(`${OWN_RELAY_TEXT} ${LOOKUP_TEXT}`);
    expect(LOOKUP_TEXT).toContain("still uses the public lookup service");
  });
});

describe("the answers of the core", () => {
  test("an io answer of Turn off shows its text, and the state shows off", async () => {
    const core = fakeCore(ON);
    const text =
      "Remote access is off now, but the app could not save it. It can turn on again at the next start.";
    core.api.setRemoteAccess.mockImplementation(() => {
      core.set(OFF);
      return Promise.reject(new CoreError("io", text));
    });
    const { group, toggle } = await show(core);
    await settle(() => fireEvent.click(toggle()));
    const line = within(group()).getByText(text);
    expect(line.getAttribute("role")).toBe("status");
    expect(line.className).toContain("settings-warning");
    expect(toggle().checked).toBe(false);
    // The switch is off, so "Turn off again" tries the save again.
    core.api.setRemoteAccess.mockImplementation(() => Promise.resolve());
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Turn off again" })),
    );
    expect(core.api.setRemoteAccess).toHaveBeenLastCalledWith({ kind: "turn_off" });
    expect(core.api.setRemoteAccess).toHaveBeenCalledTimes(2);
    expect(within(group()).queryByText(text)).toBeNull();
  });

  test("the warning of an old Turn off goes away when remote access turns on again", async () => {
    const core = fakeCore(ON);
    const text =
      "Remote access is off now, but the app could not save it. It can turn on again at the next start.";
    core.api.setRemoteAccess.mockImplementation((change) => {
      if (change.kind === "turn_off") {
        core.set(OFF);
        return Promise.reject(new CoreError("io", text));
      }
      core.set(ON);
      return Promise.resolve();
    });
    const { group, toggle } = await show(core);
    await settle(() => fireEvent.click(toggle()));
    expect(within(group()).getByText(text)).toBeTruthy();
    await settle(() => fireEvent.click(toggle()));
    expect(core.api.setRemoteAccess).toHaveBeenLastCalledWith({ kind: "turn_on" });
    expect(toggle().checked).toBe(true);
    expect(within(group()).queryByText(text)).toBeNull();
    expect(within(group()).queryByRole("button", { name: "Turn off again" })).toBeNull();
  });

  test("a new Turn on clears the warning of an old Turn off, also when it fails", async () => {
    const core = fakeCore(ON);
    const text =
      "Remote access is off now, but the app could not save it. It can turn on again at the next start.";
    core.api.setRemoteAccess.mockImplementation((change) => {
      if (change.kind === "turn_off") {
        core.set(OFF);
        return Promise.reject(new CoreError("io", text));
      }
      core.set({ ...OFF, state: { kind: "failed", reason: { kind: "key_store_refused" } } });
      return Promise.resolve();
    });
    const { group, toggle } = await show(core);
    await settle(() => fireEvent.click(toggle()));
    expect(within(group()).getByText(text)).toBeTruthy();
    await settle(() => fireEvent.click(toggle()));
    expect(core.api.setRemoteAccess).toHaveBeenLastCalledWith({ kind: "turn_on" });
    expect(toggle().checked).toBe(false);
    expect(within(group()).queryByText(text)).toBeNull();
  });

  test("the warning of a Turn off shows only while the switch is off", async () => {
    const core = fakeCore(ON);
    const text =
      "Remote access is off now, but the app could not save it. It can turn on again at the next start.";
    core.api.setRemoteAccess.mockImplementation(() => {
      core.set(OFF);
      return Promise.reject(new CoreError("io", text));
    });
    const { group } = await show(core);
    await settle(() => fireEvent.click(within(group()).getByRole("switch")));
    expect(within(group()).getByText(text)).toBeTruthy();
    // Remote access turns on from another place (a start from the file).
    await core.emit(ON);
    expect(within(group()).queryByText(text)).toBeNull();
    expect(within(group()).queryByRole("button", { name: "Turn off again" })).toBeNull();
  });

  test("a Turn off blocks each other action until it answers, also in the same moment", async () => {
    const reason: Reason = { kind: "key_store_refused" };
    const core = fakeCore({ ...OFF, state: { kind: "failed", reason } });
    core.api.setRemoteAccess.mockImplementation(() => deferred<unknown>().promise);
    const { group } = await show(core);
    const off = within(group()).getByRole("button", { name: "Turn off" });
    const again = within(group()).getByRole("button", { name: "Try again" });
    // One act with two buttons: the second handler still sees the state
    // before the first click, so only the guard in `run` stops it.
    await act(async () => {
      fireEvent.click(off);
      fireEvent.click(again);
    });
    expect(core.api.setRemoteAccess).toHaveBeenCalledTimes(1);
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "turn_off" });
  });

  test("a Turn off that answers before the waiting Turn on: no Turning on… with the switch off", async () => {
    const reason: Reason = { kind: "key_store_refused" };
    const core = fakeCore({ ...OFF, state: { kind: "failed", reason } });
    const turnOn = deferred<unknown>();
    core.api.setRemoteAccess.mockImplementation((change) => {
      if (change.kind === "turn_on") return turnOn.promise;
      core.set(OFF);
      return Promise.resolve();
    });
    const { group, toggle } = await show(core);
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Try again" })));
    expect(within(group()).getByText(/^Turning on…/)).toBeTruthy();
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Turn off" })));
    expect(toggle().checked).toBe(false);
    expect(within(group()).queryByText(/Turning on…/)).toBeNull();
    expect(within(group()).getByText(QUESTION_OPEN_TEXT, { exact: false }).textContent).toBe(
      `Off. ${QUESTION_OPEN_TEXT}`,
    );
    await settle(() =>
      turnOn.reject(
        new CoreError("conflict", "Remote access stays off: it was turned off while it turned on."),
      ),
    );
    expect(within(group()).queryByText(QUESTION_OPEN_TEXT, { exact: false })).toBeNull();
    expect(within(group()).getByText("Off")).toBeTruthy();
  });

  test("Starting… with the question still open has one end mark, not two (issue #598)", async () => {
    const reason: Reason = { kind: "key_store_refused" };
    const core = fakeCore({ ...OFF, state: { kind: "failed", reason } });
    const turnOn = deferred<unknown>();
    core.api.setRemoteAccess.mockImplementation((change) => {
      if (change.kind === "turn_on") return turnOn.promise;
      // The core still says `starting` when the answer of Turn off comes.
      core.set({ ...OFF, state: { kind: "starting" } });
      return Promise.resolve();
    });
    const { group } = await show(core);
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Try again" })));
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Turn off" })));
    expect(within(group()).getByText(QUESTION_OPEN_TEXT, { exact: false }).textContent).toBe(
      `Starting… ${QUESTION_OPEN_TEXT}`,
    );
    await settle(() => turnOn.resolve(undefined));
  });

  test("a Reset clears the warning of an old Turn off (issue #598)", async () => {
    const core = fakeCore(ON);
    const text =
      "Remote access is off now, but the app could not save it. It can turn on again at the next start.";
    core.api.setRemoteAccess.mockImplementation((change) => {
      if (change.kind === "turn_off") {
        core.set(OFF);
        return Promise.reject(new CoreError("io", text));
      }
      return Promise.resolve();
    });
    const { group, toggle } = await show(core);
    await settle(() => fireEvent.click(toggle()));
    expect(within(group()).getByText(text)).toBeTruthy();
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Reset remote access…" })),
    );
    expect(core.api.setRemoteAccess).toHaveBeenLastCalledWith({ kind: "reset" });
    expect(toggle().checked).toBe(false);
    expect(within(group()).queryByText(text)).toBeNull();
    expect(within(group()).queryByRole("button", { name: "Turn off again" })).toBeNull();
  });

  test("an io answer with no change in effect is an error", async () => {
    const core = fakeCore(ON);
    const text = "The settings of remote access were not saved.";
    core.api.setRemoteAccess.mockRejectedValue(new CoreError("io", text));
    const { group } = await show(core);
    await settle(() =>
      fireEvent.change(within(group()).getByLabelText("Keep the computer awake"), {
        target: { value: "never" },
      }),
    );
    expect(within(group()).getByRole("alert").textContent).toBe(text);
  });

  test("outcomeKind: each answer of the core", () => {
    const io = (text: string) => new CoreError("io", text);
    expect(outcomeKind({ area: "switch", action: "turn_off", error: io("any") })).toBe("warning");
    expect(
      outcomeKind({ area: "phones", action: "remove", error: io("The change is in effect, x.") }),
    ).toBe("warning");
    expect(
      outcomeKind({
        area: "switch",
        action: "turn_on",
        error: io("Remote access did not turn on: the app could not save the change."),
      }),
    ).toBe("error");
    expect(
      outcomeKind({ area: "switch", action: "turn_on", error: new CoreError("conflict", "x") }),
    ).toBe("status");
    expect(
      outcomeKind({
        area: "login",
        action: "start_at_login",
        error: new CoreError("conflict", "x"),
      }),
    ).toBe("error");
  });

  test("one action at a time: two clicks in the same moment send one change", async () => {
    const core = fakeCore(ON);
    core.api.setRemoteAccess.mockImplementation(() => deferred<unknown>().promise);
    const { group } = await show(core);
    const reset = within(group()).getByRole("button", { name: "Reset remote access…" });
    const select = within(group()).getByLabelText("Keep the computer awake");
    // One act: React has not drawn the busy state between the two events.
    await act(async () => {
      fireEvent.click(reset);
      fireEvent.change(select, { target: { value: "never" } });
    });
    expect(core.api.setRemoteAccess).toHaveBeenCalledTimes(1);
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "reset" });
  });

  test("while Turning off…, the other controls are marked inactive", async () => {
    const core = fakeCore({ ...ON, phones: [PHONE] });
    core.api.setRemoteAccess.mockImplementation(() => deferred<unknown>().promise);
    const { group, toggle } = await show(core);
    await settle(() => fireEvent.click(toggle()));
    for (const name of ["Pair a phone", "Remove Test Phone A", "Reset remote access…"]) {
      expect(within(group()).getByRole("button", { name }).getAttribute("aria-disabled")).toBe(
        "true",
      );
    }
    expect(toggle().getAttribute("aria-disabled")).toBe("true");
  });

  test("an io answer of Remove shows its text, and the phone is out of the list", async () => {
    const core = fakeCore({ ...ON, phones: [PHONE] });
    const text =
      "The change is in effect, but the key store did not save it. An older copy of the settings could undo it. Try the change again.";
    core.api.revokePhone.mockImplementation(() => {
      core.set(ON);
      return Promise.reject(new CoreError("io", text));
    });
    const { group } = await show(core);
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Remove Test Phone A" })),
    );
    const dialog = screen.getByRole("dialog", { name: "Remove the phone" });
    await settle(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: "Remove phone" })),
    );
    expect(core.api.revokePhone).toHaveBeenCalledWith("a1b2c3d4");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(within(group()).getByText(text)).toBeTruthy();
    expect(within(group()).queryByText("Test Phone A")).toBeNull();
  });

  test("Start at login while remote access is not on: the conflict text of the core shows", async () => {
    const core = fakeCore(ON);
    core.api.setRemoteAccess.mockRejectedValue(
      new CoreError("conflict", "Start at login works only while remote access is on."),
    );
    const { group } = await show(core);
    await settle(() =>
      fireEvent.click(within(group()).getByRole("checkbox", { name: "Start at login" })),
    );
    expect(within(group()).getByRole("alert").textContent).toBe(
      "Start at login works only while remote access is on.",
    );
  });

  test("the state comes from the core: an event changes the page", async () => {
    const core = fakeCore(OFF);
    const { toggle } = await show(core);
    await core.emit(ON);
    expect(toggle().checked).toBe(true);
    expect(core.api.getRemoteAccess).toHaveBeenCalledTimes(2);
  });

  test("only the newest read counts", async () => {
    const core = fakeCore(OFF);
    const late = deferred<RemoteAccessView>();
    const { toggle } = await show(core);
    core.api.getRemoteAccess.mockImplementationOnce(() => late.promise);
    await core.emit(ON);
    // The second read of this event answers first.
    await core.emit(ON);
    expect(toggle().checked).toBe(true);
    await settle(() => late.resolve(OFF));
    expect(toggle().checked).toBe(true);
  });
});

describe("the pairing", () => {
  test("Pair a phone sends begin_pairing", async () => {
    const core = fakeCore(ON);
    core.api.beginPairing.mockImplementation(() => {
      core.set(showing());
      return Promise.resolve(showing());
    });
    const { group } = await show(core);
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Pair a phone" })),
    );
    expect(core.api.beginPairing).toHaveBeenCalledTimes(1);
    expect(
      within(group()).getByRole("img", { name: "The pairing code as a QR code" }),
    ).toBeTruthy();
  });

  test("show_code: the QR code, the time left, Show as text, and no Copy button", async () => {
    const core = fakeCore(showing());
    const { group, container } = await show(core);
    const qr = within(group()).getByRole("img", { name: "The pairing code as a QR code" });
    expect(qr.tagName.toLowerCase()).toBe("svg");
    expect(within(group()).getByText(PASSWORD_TEXT)).toBeTruthy();
    expect(within(group()).getByText("The code ends in 4:30.")).toBeTruthy();
    // The text shows only after "Show as text".
    expect(container.textContent).not.toContain(PAIRING_TEXT);
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Show as text" })),
    );
    expect(within(group()).getByText(PAIRING_TEXT)).toBeTruthy();
    expect(within(group()).queryByRole("button", { name: /copy/i })).toBeNull();
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Hide the text" })),
    );
    expect(container.textContent).not.toContain(PAIRING_TEXT);
  });

  test("Cancel leaves the pairing step and runs cancel_pairing", async () => {
    const core = fakeCore(showing());
    core.api.cancelPairing.mockImplementation(() => {
      core.set(ON);
      return Promise.resolve(ON);
    });
    const { group, container } = await show(core);
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Cancel" })));
    expect(core.api.cancelPairing).toHaveBeenCalledTimes(1);
    expect(within(group()).queryByRole("img")).toBeNull();
    expect(container.innerHTML).not.toContain("f".repeat(64));
  });

  test("a close of the page runs cancel_pairing, and the code goes away", async () => {
    const core = fakeCore(showing());
    const { unmount } = await show(core);
    expect(core.api.cancelPairing).not.toHaveBeenCalled();
    unmount();
    expect(core.api.cancelPairing).toHaveBeenCalledTimes(1);
    expect(core.listeners.size).toBe(0);
    expect(document.body.innerHTML).not.toContain("f".repeat(64));
  });

  test("a close of the page while the code is made ends the new code too", async () => {
    const core = fakeCore(ON);
    const made = deferred<unknown>();
    core.api.beginPairing.mockImplementation(() => made.promise);
    const { group, unmount } = await show(core);
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Pair a phone" })),
    );
    unmount();
    expect(core.api.cancelPairing).toHaveBeenCalledTimes(1);
    await act(async () => {
      made.resolve(showing());
      await made.promise;
    });
    await settle();
    expect(core.api.cancelPairing).toHaveBeenCalledTimes(2);
  });

  test("a new code closes Show as text", async () => {
    const core = fakeCore(showing());
    const { group, container } = await show(core);
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Show as text" })),
    );
    expect(within(group()).getByText(PAIRING_TEXT)).toBeTruthy();
    const next = PAIRING_TEXT.replace("f".repeat(64), "e".repeat(64));
    await core.emit(showing(next));
    expect(container.textContent).not.toContain(next);
    expect(within(group()).getByRole("button", { name: "Show as text" })).toBeTruthy();
  });

  test("the clock passes the end of the code: the code goes away and cancel_pairing runs", async () => {
    const core = fakeCore(showing());
    const clock = testClock();
    const { group, container } = await show(core, clock);
    await clock.move(269_000);
    expect(within(group()).getByText("The code ends in 0:01.")).toBeTruthy();
    expect(core.api.cancelPairing).not.toHaveBeenCalled();
    await clock.move(1_000);
    expect(core.api.cancelPairing).toHaveBeenCalledTimes(1);
    expect(within(group()).queryByRole("img")).toBeNull();
    expect(container.innerHTML).not.toContain("f".repeat(64));
    expect(within(group()).getByText("The code ended. Pair the phone again.")).toBeTruthy();
    expect(within(group()).getByRole("button", { name: "Pair again" })).toBeTruthy();
  });

  test("Cancel runs cancel_pairing also while another action waits", async () => {
    const core = fakeCore(showing());
    core.api.setRemoteAccess.mockImplementation(() => deferred<unknown>().promise);
    const { group } = await show(core);
    await settle(() =>
      fireEvent.change(within(group()).getByLabelText("Keep the computer awake"), {
        target: { value: "never" },
      }),
    );
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Cancel" })));
    expect(core.api.cancelPairing).toHaveBeenCalledTimes(1);
  });

  test("asking: Cancel runs cancel_pairing", async () => {
    const view: RemoteAccessView = {
      ...ON,
      pairing: {
        text: "",
        endsAt: NOW + 200_000,
        step: { kind: "asking", phoneName: "Test Phone B", digits: "123456" },
      },
    };
    const core = fakeCore(view);
    const { group } = await show(core);
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Cancel" })));
    expect(core.api.cancelPairing).toHaveBeenCalledTimes(1);
  });

  test("asking: the name of the phone and the text; no QR code and no pairing text", async () => {
    const view: RemoteAccessView = {
      ...ON,
      pairing: {
        text: PAIRING_TEXT,
        endsAt: NOW + 200_000,
        step: { kind: "asking", phoneName: "Test Phone B", digits: "123456" },
      },
    };
    const { group, container } = await show(fakeCore(view));
    expect(within(group()).getByText("Test Phone B")).toBeTruthy();
    expect(within(group()).getByText(ASKING_TEXT)).toBeTruthy();
    expect(within(group()).queryByRole("img")).toBeNull();
    expect(container.innerHTML).not.toContain(PAIRING_TEXT);
  });

  test("paired: Done leaves the step with cancel_pairing", async () => {
    const view: RemoteAccessView = {
      ...ON,
      pairing: { text: "", endsAt: NOW, step: { kind: "paired", phoneName: "Test Phone B" } },
    };
    const core = fakeCore(view);
    const { group } = await show(core);
    expect(within(group()).getByRole("status").textContent).toBe("“Test Phone B” is paired.");
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Done" })));
    expect(core.api.cancelPairing).toHaveBeenCalledTimes(1);
  });

  const ENDED = [
    [{ kind: "no_code" }, "The code ended. Pair the phone again."],
    [{ kind: "wrong_code" }, "A phone sent a wrong code. The code is ended. Pair the phone again."],
    [{ kind: "code_used" }, "Another device used this code. Pair the phone again."],
    [{ kind: "declined" }, "You chose Do not allow. The phone was not paired."],
    [
      { kind: "too_many_phones" },
      "This computer has 8 paired phones. Remove a phone, then pair again.",
    ],
    [
      { kind: "bad_device_key" },
      "The computer refused the key of the phone. Pair the phone again.",
    ],
    [{ kind: "version", side: "phone" }, "Update the phone app, then pair again."],
    [{ kind: "version", side: "computer" }, "Update the app on the computer, then pair again."],
    [{ kind: "a_new_kind" }, "The pairing ended. Pair the phone again."],
  ] as [Reason, string][];

  // After a wrong code, a version refusal, a refused device key or a ninth
  // phone, the core shows `ended` but keeps the pairing window open (design
  // 8.5): Close is the action that ends it.
  test.each(ENDED)("ended { %o }: Close runs cancel_pairing", async (reason, text) => {
    const view: RemoteAccessView = {
      ...ON,
      pairing: { text: "", endsAt: NOW + 200_000, step: { kind: "ended", reason } },
    };
    const core = fakeCore(view);
    const { group } = await show(core);
    expect(within(group()).getByText(text)).toBeTruthy();
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Close" })));
    expect(core.api.cancelPairing).toHaveBeenCalledTimes(1);
    expect(core.api.beginPairing).not.toHaveBeenCalled();
  });

  test.each(ENDED)("ended { %o }: the sentence and Pair again", async (reason, text) => {
    const view: RemoteAccessView = {
      ...ON,
      pairing: { text: "", endsAt: NOW, step: { kind: "ended", reason } },
    };
    const core = fakeCore(view);
    const { group } = await show(core);
    expect(within(group()).getByText(text)).toBeTruthy();
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Pair again" })),
    );
    expect(core.api.beginPairing).toHaveBeenCalledTimes(1);
  });

  test("the group keeps the pairing text only while the step shows the code", () => {
    const asking: RemoteAccessView = {
      ...ON,
      pairing: {
        text: PAIRING_TEXT,
        endsAt: NOW,
        step: { kind: "asking", phoneName: "x", digits: "000000" },
      },
    };
    expect(keptView(asking).pairing?.text).toBe("");
    expect(keptView(showing()).pairing?.text).toBe(PAIRING_TEXT);
  });
});

describe("the phones and the other settings", () => {
  test("the list of phones with their marks; Cancel in the dialog removes nothing", async () => {
    const other: PairedPhone = {
      ...PHONE,
      key: "e5f60718",
      name: "Test Phone C",
      lastSeen: null,
      connected: false,
      confirmed: false,
    };
    const core = fakeCore({ ...ON, phones: [PHONE, other] });
    const { group } = await show(core);
    const list = within(group()).getByRole("list", { name: "Paired phones" });
    const items = within(list).getAllByRole("listitem");
    expect(items).toHaveLength(2);
    expect(within(items[0] as HTMLElement).getByText("Connected now")).toBeTruthy();
    expect(items[0]?.textContent).toContain(`Last seen time ${PHONE.lastSeen}.`);
    expect(within(items[1] as HTMLElement).getByText("Not confirmed")).toBeTruthy();
    expect(items[1]?.textContent).toContain("Not seen yet.");
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Remove Test Phone C" })),
    );
    const dialog = screen.getByRole("dialog", { name: "Remove the phone" });
    // The focus starts on Cancel: the remove is not the default button.
    expect(document.activeElement).toBe(within(dialog).getByRole("button", { name: "Cancel" }));
    await settle(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })));
    expect(core.api.revokePhone).not.toHaveBeenCalled();
  });

  test("on with no phone: the list says so", async () => {
    const { group } = await show(fakeCore(ON));
    expect(within(group()).getByText("No phone is paired.")).toBeTruthy();
  });

  test("Keep the computer awake sends the value", async () => {
    const core = fakeCore(ON);
    const { group } = await show(core);
    const select = within(group()).getByLabelText<HTMLSelectElement>("Keep the computer awake");
    expect(select.value).toBe("while_agents_work");
    await settle(() => fireEvent.change(select, { target: { value: "never" } }));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "stay_awake", value: "never" });
  });

  test("Reset remote access sends reset; the core asks in a panel of the OS", async () => {
    const core = fakeCore(ON);
    const { group } = await show(core);
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Reset remote access…" })),
    );
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({ kind: "reset" });
  });

  test("Own relay: Save sends the URL, and the public relays send none", async () => {
    const core = fakeCore(ON);
    core.api.setRemoteAccess.mockImplementation((change) => {
      if (change.kind === "own_relay") core.set({ ...ON, ownRelay: change.url });
      return Promise.resolve();
    });
    const { group } = await show(core);
    const input = within(group()).getByLabelText<HTMLInputElement>("Own relay");
    fireEvent.change(input, { target: { value: " https://relay.example.test " } });
    await settle(() => fireEvent.click(within(group()).getByRole("button", { name: "Save" })));
    expect(core.api.setRemoteAccess).toHaveBeenCalledWith({
      kind: "own_relay",
      url: "https://relay.example.test",
    });
    expect(input.value).toBe("https://relay.example.test");
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: "Use the public relays" })),
    );
    expect(core.api.setRemoteAccess).toHaveBeenLastCalledWith({ kind: "own_relay", url: null });
    expect(input.value).toBe("");
  });

  test("Own relay: a change of the core while the form has an edit shows the line of two screens", async () => {
    const core = fakeCore(ON);
    const { group } = await show(core);
    const input = within(group()).getByLabelText<HTMLInputElement>("Own relay");
    fireEvent.change(input, { target: { value: "https://mine.example.test" } });
    await core.emit({ ...ON, ownRelay: "https://other.example.test" });
    // The form keeps the text of the user.
    expect(input.value).toBe("https://mine.example.test");
    expect(within(group()).getByText(CHANGED_ELSEWHERE)).toBeTruthy();
    await settle(() =>
      fireEvent.click(within(group()).getByRole("button", { name: USE_NEW_VALUES })),
    );
    expect(input.value).toBe("https://other.example.test");
    expect(within(group()).queryByText(CHANGED_ELSEWHERE)).toBeNull();
  });

  test("Own relay: a form with no edit takes the new value of the core", async () => {
    const core = fakeCore(ON);
    const { group } = await show(core);
    await core.emit({ ...ON, ownRelay: "https://other.example.test" });
    const input = within(group()).getByLabelText<HTMLInputElement>("Own relay");
    expect(input.value).toBe("https://other.example.test");
    expect(within(group()).queryByText(CHANGED_ELSEWHERE)).toBeNull();
  });
});
