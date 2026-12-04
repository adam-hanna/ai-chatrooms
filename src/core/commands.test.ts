import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, test } from "vitest";
import type { AppInfo } from "../bindings/AppInfo";
import { appInfo } from "./commands";
import { CoreError } from "./errors";

const INFO: AppInfo = { name: "Test App", version: "1.2.3", schemaVersion: 1 };

afterEach(() => {
  clearMocks();
});

test("appInfo calls the app_info command with no arguments", async () => {
  const calls: { cmd: string; args: unknown }[] = [];
  mockIPC((cmd, args) => {
    calls.push({ cmd, args });
    return INFO;
  });

  await expect(appInfo()).resolves.toEqual(INFO);
  expect(calls).toEqual([{ cmd: "app_info", args: {} }]);
});

test("appInfo rejects with a CoreError when the command fails", async () => {
  mockIPC(() => Promise.reject({ kind: "database", message: "the database is locked" }));

  const error: unknown = await appInfo().catch((reason: unknown) => reason);

  expect(error).toBeInstanceOf(CoreError);
  expect(error).toMatchObject({ kind: "database", message: "the database is locked" });
});
