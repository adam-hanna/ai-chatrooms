// The settings group "Providers" (docs/design-m4.md, sections 6, 9 and 14.3;
// issue 5.1). The core calls are mocks: the group only shows the statuses and
// sends the actions of the user.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { type JSX, useRef, useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { ProviderSettings } from "../../bindings/ProviderSettings";
import { CoreError } from "../../core/errors";
import type { ProviderChangeKind, ProviderChangeState } from "../../state/reducer";
import { deferred, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  API_KEY_COST,
  API_KEY_LABEL,
  API_KEY_WARNING,
  CHANGE_RUNS,
  CHECK_AGAIN_HINT,
  OVERRIDE_NOTE,
  PROBE_WARNING,
  ProvidersGroup,
  type ProvidersGroupProps,
  SETTINGS_UNREAD,
  UNTESTED_VERSION,
} from "./ProvidersGroup";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const NO_SETTINGS: ProviderSettings = { apiKeyFallback: {} };

const NO_CHANGE: ProviderChangeState = { running: null, results: {} };

type StandInProps = Omit<ProvidersGroupProps, "change" | "onDismissResult"> & {
  /** The state of the controller at the start (a change from before this page). */
  change?: ProviderChangeState;
};

/**
 * The group with a stand-in of the controller: it keeps the running change
 * and the result of each provider as `UiState.providerChange` does, and
 * refuses a change while one runs.
 */
function StandIn(props: StandInProps): JSX.Element {
  const [change, setChange] = useState(props.change ?? NO_CHANGE);
  const running = useRef(props.change?.running != null);
  function only(provider: string, kind: ProviderChangeKind, run: () => Promise<void>) {
    if (running.current) return Promise.reject(new CoreError("invalid", "a change runs"));
    running.current = true;
    setChange({ running: { provider, kind }, results: {} });
    const end = (error: CoreError | null) => {
      running.current = false;
      setChange((current) => ({
        running: null,
        results: { ...current.results, [provider]: { kind, error } },
      }));
    };
    return run().then(
      () => end(null),
      (reason: unknown) => {
        end(reason instanceof CoreError ? reason : new CoreError("internal", String(reason)));
        throw reason;
      },
    );
  }
  return (
    <ProvidersGroup
      {...props}
      change={change}
      onChooseCli={(id) => only(id, "choose", () => props.onChooseCli(id))}
      onClearCli={(id) => only(id, "clear", () => props.onClearCli(id))}
      onSetApiKeyFallback={(id, on) =>
        only(id, on ? "key-on" : "key-off", () => props.onSetApiKeyFallback(id, on))
      }
      onDismissResult={(id) =>
        setChange(({ running: now, results: { [id]: _gone, ...rest } }) => ({
          running: now,
          results: rest,
        }))
      }
    />
  );
}

function renderGroup(change: Partial<StandInProps> = {}) {
  const props: StandInProps = {
    statuses: [provider("a")],
    settings: NO_SETTINGS,
    settingsReadFailed: false,
    onCheckAgain: vi.fn(() => Promise.resolve()),
    onChooseCli: vi.fn(() => Promise.resolve()),
    onClearCli: vi.fn(() => Promise.resolve()),
    onSetApiKeyFallback: vi.fn(() => Promise.resolve()),
    ...change,
  };
  const view = render(<StandIn {...props} />);
  return { ...view, props };
}

/** The section of one provider, by its display name. */
function section(name: string): HTMLElement {
  return screen.getByRole("region", { name: new RegExp(`^${name}`) });
}

/** The value of a fact (`dt` and `dd`) of a section. */
function fact(element: HTMLElement, term: string): string {
  const terms = [...element.querySelectorAll("dt")];
  const found = terms.find((item) => item.textContent === term);
  return found?.nextElementSibling?.textContent ?? "";
}

describe("the statuses", () => {
  test("a usable provider shows its path and source, version, login and route", async () => {
    renderGroup({
      statuses: [
        provider("a", {
          displayName: "Alpha CLI",
          install: { state: "installed", path: "/Users/someone/bin/alpha", version: "2.1.0" },
          source: "path",
          versionTested: true,
          route: "subscription",
        }),
      ],
    });
    await settle();
    expect(screen.getByRole("group", { name: "Providers" })).toBeTruthy();
    const alpha = section("Alpha CLI");
    expect(within(alpha).getByRole("heading").textContent).toBe("Alpha CLI (Ready)");
    // The home folder shows as ~ (issue #147).
    expect(fact(alpha, "Path")).toBe("~/bin/alpha (found on your PATH)");
    expect(fact(alpha, "Version")).toBe("2.1.0");
    expect(fact(alpha, "Login")).toBe("Subscription login");
    expect(fact(alpha, "Route")).toBe("Subscription");
    expect(within(alpha).queryByRole("note")).toBeNull();
    expect(screen.getByText(CHECK_AGAIN_HINT)).toBeTruthy();
  });

  test("the name and the path are isolated for bidi text", async () => {
    renderGroup({
      statuses: [
        provider("a", {
          displayName: "‮evil",
          install: { state: "installed", path: "/opt/‮bin/a", version: "1" },
        }),
      ],
    });
    await settle();
    const name = screen.getByText("‮evil");
    expect(name.tagName).toBe("BDI");
    const path = screen.getByText("/opt/‮bin/a");
    expect(path.tagName).toBe("BDI");
    expect(path.getAttribute("dir")).toBe("ltr");
  });

  test("not found", async () => {
    renderGroup({
      statuses: [provider("a", { install: { state: "not_found" }, usable: false, route: null })],
    });
    await settle();
    const a = section("Provider a");
    expect(within(a).getByRole("heading").textContent).toBe("Provider a (Not usable)");
    expect(within(a).getByText(/^The CLI was not found\. Install it or choose it/)).toBeTruthy();
    expect(fact(a, "Path")).toBe("Not found");
    expect(fact(a, "Route")).toBe("None: no agent of this provider can start");
    expect(within(a).queryByText("Version")).toBeNull();
  });

  test("a configured path that is not a program offers Use automatic", async () => {
    const { props } = renderGroup({
      statuses: [
        provider("a", {
          install: { state: "configured_path_missing", path: "/tmp/gone" },
          source: "setting",
          usable: false,
        }),
      ],
    });
    await settle();
    expect(screen.getByText(/The configured CLI path is not an executable file/)).toBeTruthy();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use automatic" })));
    expect(props.onClearCli).toHaveBeenCalledWith("a");
    expect(screen.getByText("The app now finds the CLI by itself.")).toBeTruthy();
  });

  test("a missing file that the override variable names offers no Use automatic", async () => {
    // Use automatic removes only the setting; the variable still wins.
    renderGroup({
      statuses: [
        provider("a", {
          install: { state: "configured_path_missing", path: "/tmp/gone" },
          source: "override",
          usable: false,
        }),
      ],
    });
    await settle();
    const a = section("Provider a");
    expect(within(a).getByText(/The configured CLI path is not an executable file/)).toBeTruthy();
    expect(within(a).getByText(OVERRIDE_NOTE)).toBeTruthy();
    expect(within(a).queryByRole("button", { name: "Use automatic" })).toBeNull();
  });

  test("an untested version shows its warning and stays usable", async () => {
    renderGroup({ statuses: [provider("a", { versionTested: false })] });
    await settle();
    const a = section("Provider a");
    expect(within(a).getByRole("note").textContent).toBe(UNTESTED_VERSION);
    expect(within(a).getByRole("heading").textContent).toBe("Provider a (Ready)");
  });

  test("login needed names the login command and Check again", async () => {
    renderGroup({
      statuses: [provider("a", { credential: "login_needed", usable: false, route: null })],
    });
    await settle();
    const a = section("Provider a");
    expect(fact(a, "Login")).toBe("Login needed (log in: a login)");
    expect(
      within(a).getByText(
        'The login must be renewed. Run "a login" in a terminal, then click Check again.',
      ),
    ).toBeTruthy();
  });

  test("another credential says that the app does not use it", async () => {
    renderGroup({
      statuses: [provider("a", { credential: "other_credential", usable: false, route: null })],
    });
    await settle();
    const a = section("Provider a");
    expect(fact(a, "Login")).toBe("A credential that the app does not use (log in: a login)");
    expect(
      within(a).getByText(/uses a credential that the app does not use \(an API key helper/),
    ).toBeTruthy();
  });

  test("the API-key route shows the route with its warning text", async () => {
    renderGroup({
      statuses: [
        provider("a", {
          credential: "no_credential",
          route: "api_key",
          apiKeyFallback: true,
          usable: true,
        }),
      ],
      settings: { apiKeyFallback: { a: true } },
    });
    await settle();
    const a = section("Provider a");
    expect(within(a).getByRole("heading").textContent).toBe("Provider a (Ready, on your API key)");
    expect(fact(a, "Route")).toBe("API key (your subscription login is not found)");
    expect(within(a).getByLabelText<HTMLInputElement>(API_KEY_LABEL).checked).toBe(true);
  });

  test("a failed probe, a catalog note and an override variable show their texts", async () => {
    renderGroup({
      statuses: [
        provider("a", {
          probeFailed: true,
          source: "override",
          catalogNote: "The user file /Users/someone/x.json was not used: bad JSON.",
        }),
      ],
    });
    await settle();
    const a = section("Provider a");
    expect(within(a).getByRole("note").textContent).toBe(PROBE_WARNING);
    expect(within(a).getByText("The user file ~/x.json was not used: bad JSON.")).toBeTruthy();
    expect(within(a).getByText(OVERRIDE_NOTE)).toBeTruthy();
    expect(fact(a, "Path")).toContain("(set by an environment variable)");
    // Use automatic does not remove a variable.
    expect(within(a).queryByRole("button", { name: "Use automatic" })).toBeNull();
  });

  test("no status", async () => {
    renderGroup({ statuses: [] });
    await settle();
    expect(screen.getByText("No provider status is available.")).toBeTruthy();
  });
});

describe("Check again", () => {
  test("it is busy while the check runs, and a second click joins it", async () => {
    const check = deferred<void>();
    const onCheckAgain = vi.fn(() => check.promise);
    renderGroup({ onCheckAgain });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Check again" }));
    const busy = screen.getByRole("button", { name: "Checking…" });
    expect(busy.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(busy);
    expect(onCheckAgain).toHaveBeenCalledTimes(1);
    await settle(() => check.resolve());
    expect(screen.getByRole("button", { name: "Check again" })).toBeTruthy();
    expect(screen.getByText("The check is done. The statuses below are new.")).toBeTruthy();
  });

  test("a failed check shows the error of the core", async () => {
    renderGroup({ onCheckAgain: () => Promise.reject(new CoreError("internal", "stopped")) });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Check again" })));
    expect(screen.getByRole("alert").textContent).toBe("The check failed: stopped");
  });
});

describe("Choose CLI", () => {
  test("it sends the provider, and blocks each change of each provider while the panel is open", async () => {
    const panel = deferred<void>();
    const onChooseCli = vi.fn(() => panel.promise);
    renderGroup({ statuses: [provider("a"), provider("b")], onChooseCli });
    await settle();
    const buttons = screen.getAllByRole("button", { name: "Choose CLI…" });
    fireEvent.click(buttons[1] as HTMLElement);
    expect(onChooseCli).toHaveBeenCalledWith("b");
    // The other provider cannot open a second panel.
    const other = within(section("Provider a")).getByRole("button", { name: "Choose CLI…" });
    expect(other.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(other);
    expect(onChooseCli).toHaveBeenCalledTimes(1);
    // The key toggles also wait (one change of the provider settings at a time).
    const toggle = within(section("Provider a")).getByLabelText(API_KEY_LABEL);
    expect(toggle.getAttribute("aria-disabled")).toBe("true");
    expect(within(section("Provider a")).getByText(CHANGE_RUNS)).toBeTruthy();
    await settle(() => panel.resolve());
    expect(onChooseCli).toHaveBeenCalledTimes(1);
    expect(other.getAttribute("aria-disabled")).toBe("false");
    expect(
      within(section("Provider b")).getByText(
        "The file panel is closed. The status above shows the CLI that the app uses.",
      ),
    ).toBeTruthy();
  });

  test("the error of a second panel (invalid) shows its text", async () => {
    renderGroup({
      onChooseCli: () => Promise.reject(new CoreError("invalid", "A file panel is already open.")),
    });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Choose CLI…" })));
    expect(screen.getByRole("alert").textContent).toBe(
      "The CLI was not changed: A file panel is already open.",
    );
  });

  test("Use automatic shows only for a CLI that the setting gives", async () => {
    renderGroup({ statuses: [provider("a", { source: "path" })] });
    await settle();
    expect(screen.queryByRole("button", { name: "Use automatic" })).toBeNull();
    cleanup();
    const { props } = renderGroup({ statuses: [provider("a", { source: "setting" })] });
    await settle();
    expect(fact(section("Provider a"), "Path")).toContain("(set in Settings)");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use automatic" })));
    expect(props.onClearCli).toHaveBeenCalledWith("a");
  });
});

/**
 * A stand-in of the core for the toggles: the answer of a change gives the
 * stored settings and the statuses. `StandIn` keeps the change state.
 */
function KeyHarness(props: {
  /** Gives the stored value after the change, or rejects (then `stored` gives it). */
  onSet(provider: string, on: boolean): Promise<void>;
  /** The stored value of each provider after a failed change. */
  storedAfterError?: { [provider: string]: boolean };
  /** A failed read of the stored settings after each change. */
  readFails?: boolean;
  start?: { [provider: string]: boolean };
  providers?: string[];
}): JSX.Element {
  const [stored, setStored] = useState(props.start ?? {});
  const [readFailed, setReadFailed] = useState(false);
  const statuses = (props.providers ?? ["a"]).map((id) =>
    provider(id, {
      credential: "no_credential",
      usable: stored[id] === true,
      route: stored[id] === true ? "api_key" : null,
      apiKeyFallback: stored[id] === true,
    }),
  );
  return (
    <StandIn
      statuses={statuses}
      settings={{ apiKeyFallback: stored }}
      settingsReadFailed={readFailed}
      onCheckAgain={() => Promise.resolve()}
      onChooseCli={() => Promise.resolve()}
      onClearCli={() => Promise.resolve()}
      onSetApiKeyFallback={async (id, next) => {
        try {
          await props.onSet(id, next);
          setStored((current) => ({ ...current, [id]: next }));
        } catch (reason: unknown) {
          if (props.storedAfterError !== undefined) setStored(props.storedAfterError);
          throw reason;
        } finally {
          if (props.readFails === true) setReadFailed(true);
        }
      }}
    />
  );
}

describe("Use my API key", () => {
  test("it is off by default and shows its warning before the user turns it on", async () => {
    renderGroup();
    await settle();
    const toggle = screen.getByLabelText<HTMLInputElement>(API_KEY_LABEL);
    expect(toggle.checked).toBe(false);
    expect(screen.getByText(API_KEY_WARNING)).toBeTruthy();
    expect(toggle.getAttribute("aria-describedby")).toBe(
      screen.getByText(API_KEY_WARNING).getAttribute("id"),
    );
  });

  test("on asks first with the cost, then sends the setting and shows the new statuses", async () => {
    const onSet = vi.fn(() => Promise.resolve());
    render(<KeyHarness onSet={onSet} />);
    await settle();
    const toggle = screen.getByLabelText<HTMLInputElement>(API_KEY_LABEL);
    fireEvent.click(toggle);
    await settle();
    // Nothing is sent before the answer to the question.
    expect(onSet).not.toHaveBeenCalled();
    const question = screen.getByRole("group", { name: /^Turn on "Use my API key"/ });
    expect(question.textContent).toContain(API_KEY_COST);
    const confirm = within(question).getByRole("button", { name: "Use my API key" });
    fireEvent.click(confirm);
    // The focus goes back to the toggle at once, not to the body.
    expect(document.activeElement).toBe(toggle);
    await settle();
    expect(onSet).toHaveBeenCalledWith("a", true);
    expect(toggle.checked).toBe(true);
    expect(fact(section("Provider a"), "Route")).toBe(
      "API key (your subscription login is not found)",
    );
    expect(screen.queryByRole("group", { name: /^Turn on/ })).toBeNull();
  });

  test("the question takes the focus on Cancel: Enter, Space and Escape never turn the key on", async () => {
    const onSet = vi.fn(() => Promise.resolve());
    render(<KeyHarness onSet={onSet} />);
    await settle();
    const toggle = screen.getByLabelText<HTMLInputElement>(API_KEY_LABEL);
    fireEvent.click(toggle);
    await settle();
    const cancel = screen.getByRole("button", { name: "Cancel" });
    expect(document.activeElement).toBe(cancel);
    expect(document.activeElement).not.toBe(screen.getByRole("button", { name: "Use my API key" }));
    // A second key press on the focused element: Enter and Space click Cancel.
    fireEvent.keyDown(cancel, { key: "Enter" });
    fireEvent.click(cancel);
    expect(screen.queryByRole("group", { name: /^Turn on/ })).toBeNull();
    expect(document.activeElement).toBe(toggle);
    fireEvent.click(toggle);
    await settle();
    fireEvent.keyDown(screen.getByRole("button", { name: "Cancel" }), { key: " " });
    fireEvent.keyDown(screen.getByRole("button", { name: "Cancel" }), { key: "Escape" });
    expect(screen.queryByRole("group", { name: /^Turn on/ })).toBeNull();
    expect(document.activeElement).toBe(toggle);
    expect(onSet).not.toHaveBeenCalled();
    expect(toggle.checked).toBe(false);
  });

  test("off sends at once, is busy until the release returns, and says what comes next", async () => {
    const release = deferred<void>();
    const onSet = vi.fn(() => release.promise);
    render(<KeyHarness onSet={onSet} start={{ a: true }} />);
    await settle();
    fireEvent.click(screen.getByLabelText(API_KEY_LABEL));
    expect(onSet).toHaveBeenCalledWith("a", false);
    expect(screen.getByText("Turning off…")).toBeTruthy();
    // A second click while the release runs sends nothing.
    fireEvent.click(screen.getByLabelText(API_KEY_LABEL));
    expect(onSet).toHaveBeenCalledTimes(1);
    await settle(() => release.resolve());
    expect(screen.getByLabelText<HTMLInputElement>(API_KEY_LABEL).checked).toBe(false);
    expect(
      screen.getByText(
        "The setting is off. No new turn of this provider starts on your API key. After you log in again with your subscription, click Check again.",
      ),
    ).toBeTruthy();
  });

  test("while one provider changes, each toggle and each question of the others is blocked", async () => {
    const release = deferred<void>();
    const onSet = vi.fn((_id: string, _on: boolean) => release.promise);
    render(<KeyHarness onSet={onSet} start={{ a: true }} providers={["a", "b"]} />);
    await settle();
    // B's question is open, then A goes off.
    const toggleB = within(section("Provider b")).getByLabelText<HTMLInputElement>(API_KEY_LABEL);
    fireEvent.click(toggleB);
    await settle();
    fireEvent.click(within(section("Provider a")).getByLabelText(API_KEY_LABEL));
    expect(onSet).toHaveBeenCalledWith("a", false);
    const b = section("Provider b");
    expect(toggleB.getAttribute("aria-disabled")).toBe("true");
    expect(within(b).getByText(CHANGE_RUNS)).toBeTruthy();
    const confirm = within(b).getByRole("button", { name: "Use my API key" });
    expect(confirm.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(confirm);
    fireEvent.click(toggleB);
    expect(
      within(b).getByRole("button", { name: "Choose CLI…" }).getAttribute("aria-disabled"),
    ).toBe("true");
    expect(onSet).toHaveBeenCalledTimes(1);
    await settle(() => release.resolve());
    expect(toggleB.getAttribute("aria-disabled")).toBe("false");
    await settle(() => fireEvent.click(within(b).getByRole("button", { name: "Use my API key" })));
    expect(onSet).toHaveBeenLastCalledWith("b", true);
  });

  test("a change that runs from before this page blocks each toggle", async () => {
    const { props } = renderGroup({
      statuses: [provider("a"), provider("b")],
      change: { running: { provider: "b", kind: "key-off" }, results: {} },
    });
    await settle();
    const toggle = within(section("Provider a")).getByLabelText(API_KEY_LABEL);
    expect(toggle.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(toggle);
    await settle();
    expect(screen.queryByRole("group", { name: /^Turn on/ })).toBeNull();
    fireEvent.click(within(section("Provider a")).getByRole("button", { name: "Choose CLI…" }));
    expect(props.onChooseCli).not.toHaveBeenCalled();
    expect(within(section("Provider a")).getByText(CHANGE_RUNS)).toBeTruthy();
    // The provider of the change shows its own change, not "another change".
    expect(within(section("Provider b")).getByText("Turning off…")).toBeTruthy();
    expect(within(section("Provider b")).queryByText(CHANGE_RUNS)).toBeNull();
  });

  test("a failed read of the stored settings blocks each toggle and says why", async () => {
    const { props } = renderGroup({
      settingsReadFailed: true,
      settings: { apiKeyFallback: { a: true } },
    });
    await settle();
    const toggle = screen.getByLabelText(API_KEY_LABEL);
    expect(toggle.getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(toggle);
    await settle();
    expect(props.onSetApiKeyFallback).not.toHaveBeenCalled();
    expect(screen.getByText(SETTINGS_UNREAD)).toBeTruthy();
    // Choose CLI does not write the key settings: it stays usable.
    expect(screen.getByRole("button", { name: "Choose CLI…" }).getAttribute("aria-disabled")).toBe(
      "false",
    );
  });

  test("an error of off shows the text of the core and the stored value of the read", async () => {
    const text =
      "The setting is off. At least 2 agents did not confirm in time; each one drops its key process when it reads the command.";
    const onSet = vi.fn(() => Promise.reject(new CoreError("unavailable", text)));
    render(<KeyHarness onSet={onSet} start={{ a: true }} storedAfterError={{ a: false }} />);
    await settle();
    await settle(() => fireEvent.click(screen.getByLabelText(API_KEY_LABEL)));
    expect(onSet).toHaveBeenCalledWith("a", false);
    expect(screen.getByRole("alert").textContent).toBe(`${text} The stored setting is now off.`);
    expect(screen.getByLabelText<HTMLInputElement>(API_KEY_LABEL).checked).toBe(false);
  });

  test("an error of on that wrote the setting says that it is on, never 'not changed'", async () => {
    const text = "The setting is off. 1 agent did not confirm in time.";
    const onSet = vi.fn(() => Promise.reject(new CoreError("unavailable", text)));
    render(<KeyHarness onSet={onSet} storedAfterError={{ a: true }} />);
    await settle();
    fireEvent.click(screen.getByLabelText(API_KEY_LABEL));
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use my API key" })));
    const alert = screen.getByRole("alert").textContent ?? "";
    expect(alert).toBe(`${text} The stored setting is now on.`);
    expect(alert).not.toContain("not changed");
  });

  test("an error with a failed read after it says that the value is not known", async () => {
    const onSet = vi.fn(() => Promise.reject(new CoreError("io", "disk full")));
    render(<KeyHarness onSet={onSet} readFails />);
    await settle();
    fireEvent.click(screen.getByLabelText(API_KEY_LABEL));
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use my API key" })));
    expect(screen.getByRole("alert").textContent).toBe(
      "disk full. The app could not read the stored setting.",
    );
    expect(screen.getByLabelText(API_KEY_LABEL).getAttribute("aria-disabled")).toBe("true");
  });
});
