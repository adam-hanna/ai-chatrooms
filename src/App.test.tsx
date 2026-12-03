import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, test } from "vitest";
import { App } from "./App";
import type { AppInfo } from "./bindings/AppInfo";
import { EVENTS } from "./core/events";

const INFO: AppInfo = { name: "Test App", version: "1.2.3", schemaVersion: 7 };

afterEach(async () => {
  cleanup();
  // The hook stops its listener in a promise callback after the unmount. Let it
  // run before the mocks go away.
  await new Promise((resolve) => setTimeout(resolve, 0));
  clearMocks();
});

test("shows the app info that the app_info command returns", async () => {
  mockIPC((cmd) => (cmd === "app_info" ? INFO : undefined), { shouldMockEvents: true });

  render(<App />);

  expect(screen.getByRole("status").textContent).toBe("Starting the core…");
  expect((await screen.findByRole("heading")).textContent).toBe("Test App");
  expect(screen.getByText("1.2.3")).toBeTruthy();
  expect(screen.getByText("7")).toBeTruthy();
});

test("shows the app info from the core://ready event", async () => {
  mockIPC(
    (cmd) => {
      if (cmd !== "app_info") {
        return undefined;
      }
      // The hook calls the command only after it listens, so the event reaches
      // it. The command never returns, so only the event can show the info.
      void emit(EVENTS.coreReady, INFO);
      return new Promise<never>(() => undefined);
    },
    { shouldMockEvents: true },
  );

  render(<App />);

  expect((await screen.findByRole("heading")).textContent).toBe("Test App");
});

test("shows the error when the core did not start", async () => {
  mockIPC(() => Promise.reject({ kind: "startup", message: "the core did not start: disk full" }), {
    shouldMockEvents: true,
  });

  render(<App />);

  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("the core did not start: disk full");
});
