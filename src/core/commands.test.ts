import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, test } from "vitest";
import type { AppInfo } from "../bindings/AppInfo";
import type { MessageDraft } from "../bindings/MessageDraft";
import type { NewAgent } from "../bindings/NewAgent";
import type { NewMember } from "../bindings/NewMember";
import type { NewRoom } from "../bindings/NewRoom";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import {
  addMember,
  answerClose,
  appInfo,
  COMMANDS,
  continueMessage,
  createRoom,
  decideMessage,
  deleteTemplate,
  deleteWorktree,
  getRoom,
  getTemplate,
  inspectRepo,
  listModels,
  listProviders,
  listRooms,
  listTemplates,
  markRoomRead,
  postMessage,
  readMessages,
  readRoomEvents,
  removeMember,
  retryMember,
  roomTemplate,
  saveTemplate,
  setRoomState,
  updateRoom,
  worktreeStatus,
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

const AGENT: NewAgent = {
  name: "impl",
  role: "implementer",
  provider: "p",
  model: null,
  effort: null,
  prompt: "",
  isModerator: false,
  worktree: false,
};

const SPEC: NewRoom = {
  name: "billing",
  brief: "",
  repoPath: "/repo",
  agents: [
    {
      name: "impl",
      role: "implementer",
      provider: "p",
      model: null,
      effort: null,
      prompt: "",
      isModerator: false,
      worktree: false,
    },
  ],
  baseBranch: null,
  settings: DEFAULT_ROOM_SETTINGS,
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
  // M2 (docs/design-m2.md, section 11.1).
  const patch = { brief: "b", settings: null };
  const member: NewMember = {
    agent: { ...AGENT },
    catchUp: { kind: "none", count: 0 },
  };
  const decision = { action: "dismiss", reason: "done" } as const;
  await updateRoom("r1", patch);
  await setRoomState("r1", "pause");
  await addMember("r1", member);
  await removeMember("m1");
  await markRoomRead("r1", 3);
  await decideMessage("r1", 2, decision);
  await continueMessage("r1", 2);
  await answerClose("r1", true);
  await readRoomEvents("r1", null, 5, 10);
  await listTemplates();
  await getTemplate("t1");
  await saveTemplate("t", SPEC, false);
  await deleteTemplate("t1");
  await roomTemplate("r1");
  await inspectRepo("/repo");
  await worktreeStatus("m1");
  await deleteWorktree("m1", true);
  await listModels("p", false);

  expect(calls).toEqual([
    { cmd: "list_providers", args: { refresh: true } },
    { cmd: "list_rooms", args: {} },
    { cmd: "create_room", args: { spec: SPEC } },
    { cmd: "get_room", args: { roomId: "r1" } },
    { cmd: "read_messages", args: { roomId: "r1", afterSeq: 4, limit: null } },
    { cmd: "post_message", args: { roomId: "r1", draft: DRAFT } },
    { cmd: "retry_member", args: { memberId: "m1" } },
    { cmd: "update_room", args: { roomId: "r1", patch } },
    { cmd: "set_room_state", args: { roomId: "r1", action: "pause" } },
    { cmd: "add_member", args: { roomId: "r1", member } },
    { cmd: "remove_member", args: { memberId: "m1" } },
    { cmd: "mark_room_read", args: { roomId: "r1", seq: 3 } },
    { cmd: "decide_message", args: { roomId: "r1", seq: 2, decision } },
    { cmd: "continue_message", args: { roomId: "r1", seq: 2 } },
    { cmd: "answer_close", args: { roomId: "r1", accept: true } },
    { cmd: "read_room_events", args: { roomId: "r1", afterId: null, beforeId: 5, limit: 10 } },
    { cmd: "list_templates", args: {} },
    { cmd: "get_template", args: { id: "t1" } },
    { cmd: "save_template", args: { name: "t", spec: SPEC, replace: false } },
    { cmd: "delete_template", args: { id: "t1" } },
    { cmd: "room_template", args: { roomId: "r1" } },
    { cmd: "inspect_repo", args: { path: "/repo" } },
    { cmd: "worktree_status", args: { memberId: "m1" } },
    { cmd: "delete_worktree", args: { memberId: "m1", force: true } },
    { cmd: "list_models", args: { provider: "p", refresh: false } },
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
