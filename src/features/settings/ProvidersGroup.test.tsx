// The settings group "Providers" (docs/design-m4.md, sections 6, 9 and 14.3;
// issue 5.1). The core calls are mocks: the group only shows the statuses and
// sends the actions of the user.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { type JSX, useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { ProviderSettings } from "../../bindings/ProviderSettings";
import { CoreError } from "../../core/errors";
import { deferred, provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  API_KEY_COST,
  API_KEY_LABEL,
  API_KEY_WARNING,
  CHECK_AGAIN_HINT,
  OVERRIDE_NOTE,
  PROBE_WARNING,
  ProvidersGroup,
  type ProvidersGroupProps,
  UNTESTED_VERSION,
} from "./ProvidersGroup";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const NO_SETTINGS: ProviderSettings = { apiKeyFallback: {} };

function renderGroup(change: Partial<ProvidersGroupProps> = {}) {
  const props: ProvidersGroupProps = {
    statuses: [provider("a")],
    settings: NO_SETTINGS,
    onCheckAgain: vi.fn(() => Promise.resolve()),
    onChooseCli: vi.fn(() => Promise.resolve()),
    onClearCli: vi.fn(() => Promise.resolve()),
    onSetApiKeyFallback: vi.fn(() => Promise.resolve()),
    ...change,
  };
  const view = render(<ProvidersGroup {...props} />);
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
  test("it sends the provider, and blocks each Choose CLI while the panel is open", async () => {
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
 * A stand-in of the core for the toggle: the answer of the command gives the
 * new settings and statuses, as `set_provider_settings` does.
 */
function KeyHarness(props: {
  onSet(provider: string, on: boolean): Promise<void>;
  start?: boolean;
}): JSX.Element {
  const [on, setOn] = useState(props.start ?? false);
  const status = provider("a", {
    credential: "no_credential",
    usable: on,
    route: on ? "api_key" : null,
    apiKeyFallback: on,
  });
  return (
    <ProvidersGroup
      statuses={[status]}
      settings={{ apiKeyFallback: { a: on } }}
      onCheckAgain={() => Promise.resolve()}
      onChooseCli={() => Promise.resolve()}
      onClearCli={() => Promise.resolve()}
      onSetApiKeyFallback={async (provider, next) => {
        await props.onSet(provider, next);
        setOn(next);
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
    fireEvent.click(screen.getByLabelText(API_KEY_LABEL));
    await settle();
    // Nothing is sent before the answer to the question.
    expect(onSet).not.toHaveBeenCalled();
    const question = screen.getByRole("group", { name: /^Turn on "Use my API key"/ });
    expect(question.textContent).toContain(API_KEY_COST);
    const confirm = within(question).getByRole("button", { name: "Use my API key" });
    expect(document.activeElement).toBe(confirm);
    await settle(() => fireEvent.click(confirm));
    expect(onSet).toHaveBeenCalledWith("a", true);
    expect(screen.getByLabelText<HTMLInputElement>(API_KEY_LABEL).checked).toBe(true);
    expect(fact(section("Provider a"), "Route")).toBe(
      "API key (your subscription login is not found)",
    );
    expect(screen.queryByRole("group", { name: /^Turn on/ })).toBeNull();
  });

  test("Cancel and Escape send nothing", async () => {
    const onSet = vi.fn(() => Promise.resolve());
    render(<KeyHarness onSet={onSet} />);
    await settle();
    const toggle = screen.getByLabelText<HTMLInputElement>(API_KEY_LABEL);
    fireEvent.click(toggle);
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("group", { name: /^Turn on/ })).toBeNull();
    expect(document.activeElement).toBe(toggle);
    fireEvent.click(toggle);
    await settle();
    fireEvent.keyDown(screen.getByRole("button", { name: "Use my API key" }), { key: "Escape" });
    expect(screen.queryByRole("group", { name: /^Turn on/ })).toBeNull();
    expect(onSet).not.toHaveBeenCalled();
    expect(toggle.checked).toBe(false);
  });

  test("off sends at once, is busy until the release returns, and says what comes next", async () => {
    const release = deferred<void>();
    const onSet = vi.fn(() => release.promise);
    render(<KeyHarness onSet={onSet} start />);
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

  test("off with a release that did not end in time shows the text of the core", async () => {
    const text =
      "The setting is off. At least 2 agents did not confirm in time; each one drops its key process when it reads the command.";
    const onSetApiKeyFallback = vi.fn(() => Promise.reject(new CoreError("unavailable", text)));
    renderGroup({
      statuses: [provider("a", { route: "api_key", apiKeyFallback: true })],
      settings: { apiKeyFallback: { a: true } },
      onSetApiKeyFallback,
    });
    await settle();
    await settle(() => fireEvent.click(screen.getByLabelText(API_KEY_LABEL)));
    expect(onSetApiKeyFallback).toHaveBeenCalledWith("a", false);
    // No "not saved" prefix: the core says that the setting is off.
    expect(screen.getByRole("alert").textContent).toBe(text);
  });

  test("a refused on shows the error of the core", async () => {
    renderGroup({
      onSetApiKeyFallback: () => Promise.reject(new CoreError("io", "disk full")),
    });
    await settle();
    fireEvent.click(screen.getByLabelText(API_KEY_LABEL));
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Use my API key" })));
    expect(screen.getByRole("alert").textContent).toBe("The setting was not changed: disk full");
  });
});
