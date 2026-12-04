import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, test } from "vitest";
import type { AppInfo } from "../bindings/AppInfo";
import type { MessageDraft } from "../bindings/MessageDraft";
import type { NewRoom } from "../bindings/NewRoom";
import {
  appInfo,
  COMMANDS,
  createRoom,
  getRoom,
  listProviders,
  listRooms,
  postMessage,
  readMessages,
  retryMember,
} from "./commands";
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

const SPEC: NewRoom = {
  name: "billing",
  brief: "",
  repoPath: "/repo",
  agents: [
    { name: "impl", role: "implementer", provider: "p", model: null, effort: null, prompt: "" },
  ],
};
const DRAFT: MessageDraft = { to: ["impl"], body: "hello", kind: null, replyTo: null };

test("each wrapper sends its command with the camelCase argument names of Tauri", async () => {
  const calls: { cmd: string; args: unknown }[] = [];
  mockIPC((cmd, args) => {
    calls.push({ cmd, args });
    return null;
  });

  await listProviders(true);
  await listRooms();
  await createRoom(SPEC);
  await getRoom("r1");
  await readMessages("r1", 4, null);
  await postMessage("r1", DRAFT);
  await retryMember("m1");

  expect(calls).toEqual([
    { cmd: "list_providers", args: { refresh: true } },
    { cmd: "list_rooms", args: {} },
    { cmd: "create_room", args: { spec: SPEC } },
    { cmd: "get_room", args: { roomId: "r1" } },
    { cmd: "read_messages", args: { roomId: "r1", afterSeq: 4, limit: null } },
    { cmd: "post_message", args: { roomId: "r1", draft: DRAFT } },
    { cmd: "retry_member", args: { memberId: "m1" } },
  ]);
  // Each command of the list has a wrapper that this test called.
  expect(new Set(calls.map((call) => call.cmd))).toEqual(
    new Set(Object.values(COMMANDS).filter((name) => name !== COMMANDS.appInfo)),
  );
});

test("a rejected command keeps its kind, for example unavailable", async () => {
  mockIPC(() => Promise.reject({ kind: "unavailable", message: "not ready" }));

  const error: unknown = await createRoom(SPEC).catch((reason: unknown) => reason);

  expect(error).toBeInstanceOf(CoreError);
  expect(error).toMatchObject({ kind: "unavailable", message: "not ready" });
});
