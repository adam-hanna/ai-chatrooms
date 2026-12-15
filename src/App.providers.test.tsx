// The API-key toggles of the Providers group with the real controller, the
// real settings page and the fake core (issue 5.1, review of PR #354, P0-1).
// `set_provider_settings` writes the whole map, so no write may carry an old
// value of another provider: one change at a time, the map from a read at the
// time of the send, and no toggle while the stored value is not known.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "./App";
import { resetSeen } from "./features/room/testDoubles";
import { API_KEY_LABEL } from "./features/settings/ProvidersGroup";
import { type CommandName, FakeCore, INFO } from "./state/fakeCore";
import {
  flushPromises,
  HUMAN,
  member,
  messages,
  provider,
  snapshot,
  summary,
} from "./state/testing";
import { failOnConsoleErrors, settle, settledScreen } from "./state/testingDom";

// The room view is not under test.
vi.mock("./features/timeline/Timeline", async () => ({
  Timeline: (await import("./features/room/testDoubles")).TimelineDouble,
}));
vi.mock("./features/composer/Composer", async () => ({
  Composer: (await import("./features/room/testDoubles")).ComposerDouble,
}));
vi.mock("./features/members/MembersPanel", async () => ({
  MembersPanel: (await import("./features/room/testDoubles")).MembersPanelDouble,
}));
vi.mock("./features/roomSettings/RoomActions", async () => ({
  RoomActions: (await import("./features/room/testDoubles")).RoomActionsDouble,
}));

failOnConsoleErrors();

beforeEach(() => {
  resetSeen();
});

afterEach(async () => {
  cleanup();
  await flushPromises();
});

async function waitForCall(core: FakeCore, name: CommandName): Promise<void> {
  await settle();
  expect(core.calls(name).length).toBeGreaterThan(0);
}

/** Starts the app with the providers a and b, and opens the settings page with {a: true} stored. */
async function onProvidersGroup(): Promise<FakeCore> {
  const core = new FakeCore();
  core.manual("getProviderSettings");
  render(<App api={core.api} />);
  await settle(() => core.listen());
  await waitForCall(core, "listRooms");
  await settle(() => {
    core.resolve("appInfo", INFO);
    core.resolve("listProviders", [provider("a"), provider("b")]);
    core.resolve("listRooms", [summary()]);
  });
  await waitForCall(core, "getRoom");
  await settle(() => {
    core.resolve("getRoom", snapshot([HUMAN, member("impl")]));
    core.resolve("readMessages", messages(1, 2));
  });
  (await settledScreen()).getByRole("heading", { name: "Review loop" });
  await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
  await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: true } }));
  return core;
}

function section(name: string): HTMLElement {
  return screen.getByRole("region", { name: new RegExp(`^${name}`) });
}

function toggle(name: string): HTMLInputElement {
  return within(section(name)).getByLabelText<HTMLInputElement>(API_KEY_LABEL);
}

/** Turns the key of B on through its question; the read before the write gets `stored`. */
async function turnOnB(core: FakeCore, stored: { [id: string]: boolean }): Promise<void> {
  fireEvent.click(toggle("Provider b"));
  await settle();
  await settle(() =>
    fireEvent.click(within(section("Provider b")).getByRole("button", { name: "Use my API key" })),
  );
  await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: stored }));
}

describe("the API-key toggles of the app (issue 5.1, P0-1)", () => {
  test("A off in flight, then B on: B waits, and its later write keeps A off", async () => {
    const core = await onProvidersGroup();
    expect(toggle("Provider a").checked).toBe(true);
    fireEvent.click(toggle("Provider a"));
    await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: true } }));
    expect(core.calls("setProviderSettings")).toEqual([[{ apiKeyFallback: { a: false } }]]);
    // The release of A runs. B cannot open its question or send.
    expect(toggle("Provider b").getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(toggle("Provider b"));
    await settle();
    expect(
      within(section("Provider b")).queryByRole("button", { name: "Use my API key" }),
    ).toBeNull();
    expect(core.log.filter((step) => step === "setProviderSettings")).toHaveLength(1);
    // A ends; the read after it gives {a: false}.
    await settle(() => core.resolve("setProviderSettings", [provider("a"), provider("b")]));
    await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: false } }));
    expect(toggle("Provider a").checked).toBe(false);
    expect(toggle("Provider b").getAttribute("aria-disabled")).toBe("false");
    await turnOnB(core, { a: false });
    expect(core.calls("setProviderSettings")).toEqual([
      [{ apiKeyFallback: { a: false, b: true } }],
    ]);
    expect(core.log.filter((step) => step === "setProviderSettings")).toHaveLength(2);
  });

  test("a failed read after A off blocks each toggle until a read works; then B keeps A off", async () => {
    const core = await onProvidersGroup();
    fireEvent.click(toggle("Provider a"));
    await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: true } }));
    await settle(() => core.resolve("setProviderSettings", [provider("a"), provider("b")]));
    await settle(() => core.reject("getProviderSettings", { kind: "database", message: "locked" }));
    // The group shows the failed read with Try again, and blocks the toggles.
    expect(screen.getByRole("group", { name: "Providers" })).toBeTruthy();
    expect(screen.getByText("The settings could not be read again: locked")).toBeTruthy();
    expect(toggle("Provider a").getAttribute("aria-disabled")).toBe("true");
    expect(toggle("Provider b").getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(toggle("Provider b"));
    await settle();
    expect(
      within(section("Provider b")).queryByRole("button", { name: "Use my API key" }),
    ).toBeNull();
    expect(core.log.filter((step) => step === "setProviderSettings")).toHaveLength(1);
    // Try again reads the stored value; the toggles work again.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Try again" })));
    await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: false } }));
    expect(toggle("Provider a").checked).toBe(false);
    expect(toggle("Provider b").getAttribute("aria-disabled")).toBe("false");
    // The map of B comes from the core at the time of the send.
    await turnOnB(core, { a: false });
    expect(core.calls("setProviderSettings")).toEqual([
      [{ apiKeyFallback: { a: false, b: true } }],
    ]);
  });

  test("Choose CLI blocks the key toggles while its panel is open, and sends no key value", async () => {
    const core = await onProvidersGroup();
    fireEvent.click(within(section("Provider a")).getByRole("button", { name: "Choose CLI…" }));
    await settle();
    expect(core.calls("chooseCliPath")).toEqual([["a"]]);
    expect(toggle("Provider a").getAttribute("aria-disabled")).toBe("true");
    expect(toggle("Provider b").getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(toggle("Provider a"));
    await settle();
    expect(core.log.filter((step) => step === "setProviderSettings")).toHaveLength(0);
    await settle(() => core.resolve("chooseCliPath", null));
    expect(toggle("Provider a").getAttribute("aria-disabled")).toBe("false");
  });

  test("closing Settings during off keeps the change: the timeout text and the stored value show when it opens again", async () => {
    const core = await onProvidersGroup();
    fireEvent.click(toggle("Provider a"));
    await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: true } }));
    expect(within(section("Provider a")).getByText("Turning off…")).toBeTruthy();
    // The user leaves the page while the release runs.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    expect(screen.queryByRole("group", { name: "Providers" })).toBeNull();
    const text =
      "The setting is off. 2 agents did not confirm in time; each one drops its key process when it reads the command.";
    await settle(() => core.reject("setProviderSettings", { kind: "unavailable", message: text }));
    await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: false } }));
    // The page opens again and reads the settings.
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
    await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: false } }));
    const a = section("Provider a");
    expect(within(a).getByRole("alert").textContent).toBe(`${text} The stored setting is now off.`);
    expect(toggle("Provider a").checked).toBe(false);
    // Dismiss removes the result.
    await settle(() => fireEvent.click(within(a).getByRole("button", { name: "Dismiss" })));
    expect(within(section("Provider a")).queryByRole("alert")).toBeNull();
  });

  test("a change that still runs when Settings opens again shows as its own change", async () => {
    const core = await onProvidersGroup();
    fireEvent.click(toggle("Provider a"));
    await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: true } }));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Settings" })));
    await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: false } }));
    expect(within(section("Provider a")).getByText("Turning off…")).toBeTruthy();
    expect(toggle("Provider b").getAttribute("aria-disabled")).toBe("true");
    await settle(() => core.resolve("setProviderSettings", [provider("a"), provider("b")]));
    await settle(() => core.resolve("getProviderSettings", { apiKeyFallback: { a: false } }));
    expect(
      within(section("Provider a")).getByText(/^The setting is off\. No new turn/),
    ).toBeTruthy();
    expect(toggle("Provider b").getAttribute("aria-disabled")).toBe("false");
  });
});
