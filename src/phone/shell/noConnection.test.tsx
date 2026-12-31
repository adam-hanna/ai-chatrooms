// When "each action is off" starts and ends in the phone shell
// (docs/design-phone.md, section 12; issue #632).

import { act, cleanup, render, screen } from "@testing-library/react";
import type { JSX } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { LinkState } from "../../bindings/LinkState";
import { useActionsOff } from "../../features/actionsOff/actionsOff";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { CONNECTED, type FakePhone, fakePhoneApi, openView } from "./fakeApi.testing";
import { ACTIONS_OFF_DELAY_MS } from "./noConnection";
import { PhoneShell } from "./PhoneShell";
import { PHONE_EVENTS } from "./types";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

/** An app with one control of a change. */
function ActApp(): JSX.Element {
  const off = useActionsOff();
  return (
    <main aria-label="The app">
      <button type="button" disabled={off.off}>
        Act
      </button>
    </main>
  );
}

/** An app that shows the raw state of the link (`down`) and one control. */
function DownApp(): JSX.Element {
  const off = useActionsOff();
  return (
    <main aria-label="The app">
      <span data-testid="down">{off.down ? "down" : "up"}</span>
      <button type="button" disabled={off.off}>
        Act
      </button>
    </main>
  );
}

async function show(phone: FakePhone): Promise<void> {
  render(<PhoneShell api={phone.api} renderApp={() => <ActApp />} />);
  await settle();
}

function actOff(): boolean {
  return (screen.getByRole("button", { name: "Act" }) as HTMLButtonElement).disabled;
}

const RETRYING: LinkState = { kind: "retrying", reason: { kind: "unreachable" }, nextTryAt: 0 };

function link(phone: FakePhone, state: LinkState): Promise<void> {
  return settle(() => phone.emit(PHONE_EVENTS.link, state));
}

function wait(ms: number): Promise<void> {
  return settle(() => {
    act(() => {
      vi.advanceTimersByTime(ms);
    });
  });
}

describe("the start of 'no connection'", () => {
  test("a quick break, a reconnect and a second break: the second break gets its full delay", async () => {
    vi.useFakeTimers();
    const phone = fakePhoneApi();
    await show(phone);
    await link(phone, RETRYING);
    await wait(500);
    await link(phone, CONNECTED);
    await wait(500);
    await link(phone, RETRYING);
    // The timer of the first break is gone: 1 500 ms after the first break, still on.
    await wait(ACTIONS_OFF_DELAY_MS - 1_000);
    expect(actOff()).toBe(false);
    await wait(999);
    expect(actOff()).toBe(false);
    await wait(1);
    expect(actOff()).toBe(true);
  });

  test("the raw state: LinkDownContext is on at once, with no delay (review of PR #635, P3-3)", async () => {
    vi.useFakeTimers();
    const phone = fakePhoneApi();
    render(<PhoneShell api={phone.api} renderApp={() => <DownApp />} />);
    await settle();
    expect(screen.getByTestId("down").textContent).toBe("up");
    await link(phone, RETRYING);
    expect(screen.getByTestId("down").textContent).toBe("down");
    expect(actOff()).toBe(false);
    await link(phone, CONNECTED);
    expect(screen.getByTestId("down").textContent).toBe("up");
  });

  test("a link that tries again turns the actions off only after the short delay", async () => {
    vi.useFakeTimers();
    const phone = fakePhoneApi();
    await show(phone);
    expect(actOff()).toBe(false);
    await link(phone, { kind: "connecting" });
    await link(phone, RETRYING);
    await wait(ACTIONS_OFF_DELAY_MS - 1);
    expect(actOff()).toBe(false);
    await wait(1);
    expect(actOff()).toBe(true);
    // The link comes back: on at once.
    await link(phone, CONNECTED);
    expect(actOff()).toBe(false);
  });

  test("a link that comes back within the delay never turns them off (no flicker)", async () => {
    vi.useFakeTimers();
    const phone = fakePhoneApi();
    await show(phone);
    await link(phone, { kind: "connecting" });
    await wait(ACTIONS_OFF_DELAY_MS - 500);
    await link(phone, CONNECTED);
    await wait(ACTIONS_OFF_DELAY_MS * 2);
    expect(actOff()).toBe(false);
  });

  test("a link that stopped turns them off at once", async () => {
    vi.useFakeTimers();
    const phone = fakePhoneApi();
    await show(phone);
    await link(phone, { kind: "stopped", reason: { kind: "remote_off" } });
    expect(actOff()).toBe(true);
  });

  test("a connected link keeps them on", async () => {
    vi.useFakeTimers();
    const phone = fakePhoneApi(openView({ link: CONNECTED }));
    await show(phone);
    await wait(ACTIONS_OFF_DELAY_MS * 4);
    expect(actOff()).toBe(false);
  });
});
