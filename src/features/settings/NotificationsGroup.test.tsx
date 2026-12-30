// The settings group "Notifications" (docs/design-m4.md, sections 9, 10 and
// 14.3; issue 5.1): five toggles and "Send a test notification".

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { type JSX, useState } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { NotificationSettings } from "../../bindings/NotificationSettings";
import { CoreError } from "../../core/errors";
import { NOTIFICATION_SETTINGS } from "../../state/fakeCore";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  NOTIFICATION_TOGGLES,
  NOTIFICATIONS_HINT,
  NotificationsGroup,
  type NotificationsGroupProps,
  TEST_SENT,
} from "./NotificationsGroup";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function renderGroup(change: Partial<NotificationsGroupProps> = {}) {
  const props: NotificationsGroupProps = {
    settings: NOTIFICATION_SETTINGS,
    onSave: vi.fn(() => Promise.resolve()),
    onTest: vi.fn(() => Promise.resolve()),
    ...change,
  };
  return { ...render(<NotificationsGroup {...props} />), props };
}

/** The core as a stand-in: a save gives the new settings, as the controller does after its read. */
function Harness(props: { onSave(next: NotificationSettings): Promise<void> }): JSX.Element {
  const [settings, setSettings] = useState(NOTIFICATION_SETTINGS);
  return (
    <NotificationsGroup
      settings={settings}
      onSave={async (next) => {
        await props.onSave(next);
        setSettings(next);
      }}
      onTest={() => Promise.resolve()}
    />
  );
}

function toggle(label: string): HTMLInputElement {
  return screen.getByLabelText<HTMLInputElement>(label);
}

describe("the toggles", () => {
  test("the five toggles show the values of the core; Room quiet is off by default", async () => {
    renderGroup();
    await settle();
    expect(screen.getByRole("group", { name: "Notifications" })).toBeTruthy();
    expect(NOTIFICATION_TOGGLES.map((item) => item.key)).toEqual([
      "approval",
      "agentError",
      "guardrail",
      "quiet",
      "apiKeyRoute",
    ]);
    for (const item of NOTIFICATION_TOGGLES) {
      expect(toggle(item.label).checked).toBe(NOTIFICATION_SETTINGS[item.key]);
    }
    expect(toggle("A room is quiet").checked).toBe(false);
    // No promise of an instant notice (the merge window of 10 s).
    expect(screen.getByText(NOTIFICATIONS_HINT).textContent).toContain("about 10 seconds");
    // #541: the text of a notice can also hold a count and the names of
    // guardrails (`notify::rules::text`).
    expect(NOTIFICATIONS_HINT).toContain("a count of requests, agents or messages");
    expect(NOTIFICATIONS_HINT).toContain("the names of the guardrails");
    expect(NOTIFICATIONS_HINT).not.toContain("only the room name");
  });

  test.each(NOTIFICATION_TOGGLES.map((item) => [item.key, item.label] as const))(
    "the toggle %s sends only its own change",
    async (key, label) => {
      const onSave = vi.fn(() => Promise.resolve());
      render(<Harness onSave={onSave} />);
      await settle();
      const before = toggle(label).checked;
      await settle(() => fireEvent.click(toggle(label)));
      expect(onSave).toHaveBeenCalledWith({ ...NOTIFICATION_SETTINGS, [key]: !before });
      expect(toggle(label).checked).toBe(!before);
    },
  );

  test("a toggle is busy during the save; a second click sends nothing", async () => {
    const save = deferred<void>();
    const onSave = vi.fn(() => save.promise);
    renderGroup({ onSave });
    await settle();
    fireEvent.click(toggle("A room is quiet"));
    expect(screen.getByText("Saving…")).toBeTruthy();
    expect(toggle("An agent needs approval").getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(toggle("An agent needs approval"));
    expect(onSave).toHaveBeenCalledTimes(1);
    await settle(() => save.resolve());
    expect(screen.queryByText("Saving…")).toBeNull();
  });

  test("a refused save shows the error of the core", async () => {
    renderGroup({ onSave: () => Promise.reject(new CoreError("database", "locked")) });
    await settle();
    await settle(() => fireEvent.click(toggle("A room is quiet")));
    expect(screen.getByRole("alert").textContent).toBe("The setting was not saved: locked");
    // The toggle shows the value of the core.
    expect(toggle("A room is quiet").checked).toBe(false);
  });
});

describe("Send a test notification", () => {
  test("it is busy, then says what to do when nothing shows", async () => {
    const sent = deferred<void>();
    const onTest = vi.fn(() => sent.promise);
    renderGroup({ onTest });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Send a test notification" }));
    fireEvent.click(screen.getByRole("button", { name: "Sending…" }));
    expect(onTest).toHaveBeenCalledTimes(1);
    await settle(() => sent.resolve());
    expect(screen.getByText(TEST_SENT)).toBeTruthy();
    expect(TEST_SENT).toContain(
      "If nothing shows, turn on notifications for the app in the notification settings of your system.",
    );
  });

  test.each(["invalid", "unavailable"] as const)(
    "an error of the kind %s shows the text of the core",
    async (kind) => {
      const text = "The OS does not permit notifications from the app.";
      renderGroup({ onTest: () => Promise.reject(new CoreError(kind, text)) });
      await settle();
      await settle(() =>
        fireEvent.click(screen.getByRole("button", { name: "Send a test notification" })),
      );
      expect(screen.getByRole("alert").textContent).toBe(text);
      expect(screen.queryByText(TEST_SENT)).toBeNull();
    },
  );

  test("another error says that the notice was not sent", async () => {
    renderGroup({
      onTest: () => Promise.reject(new CoreError("internal", "this core has no notifier")),
    });
    await settle();
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: "Send a test notification" })),
    );
    expect(screen.getByRole("alert").textContent).toBe(
      "The test notification was not sent: this core has no notifier",
    );
  });
});
