import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, test } from "vitest";
import type { AgentDefaults } from "../bindings/AgentDefaults";
import type { AgentSettings } from "../bindings/AgentSettings";
import type { AppInfo } from "../bindings/AppInfo";
import type { MessageDraft } from "../bindings/MessageDraft";
import type { NewAgent } from "../bindings/NewAgent";
import type { NewMember } from "../bindings/NewMember";
import type { NewModerator } from "../bindings/NewModerator";
import type { NewRoom } from "../bindings/NewRoom";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import {
  addMember,
  answerApproval,
  answerClose,
  appInfo,
  beginPairing,
  COMMANDS,
  cancelPairing,
  cancelUpdate,
  checkForUpdate,
  chooseCliPath,
  clearCliPath,
  compactMember,
  confirmUpdate,
  continueMessage,
  createRoom,
  decideMessage,
  deleteDatabaseCopies,
  deleteRoom,
  deleteTemplate,
  deleteWorktree,
  describeSession,
  dismissUpdateResult,
  editMember,
  exportRoom,
  exportTemplateFile,
  getAgent,
  getAgentDefaults,
  getDataInfo,
  getMemberSettings,
  getNotificationSettings,
  getProviderSettings,
  getRemoteAccess,
  getRepoTrust,
  getRoom,
  getRoomDefaults,
  getTemplate,
  getUpdateStatus,
  importTemplateFile,
  inspectRepo,
  listApprovalRules,
  listApprovals,
  listFolders,
  listModels,
  listProviders,
  listRooms,
  listSessions,
  listTemplates,
  markRoomRead,
  openReleasePage,
  postMessage,
  readMessages,
  readRoomEvents,
  readTranscript,
  readTurn,
  readTurnRow,
  removeMember,
  restartMember,
  retryMember,
  revealDataDir,
  revokeApprovalRule,
  revokePhone,
  roomTemplate,
  saveTemplate,
  sendOpenPart,
  sendTestNotification,
  setAgentDefaults,
  setApiKeyFallback,
  setModerator,
  setNotificationSettings,
  setProviderSettings,
  setRemoteAccess,
  setRepoTrust,
  setRoomDefaults,
  setRoomFullAuto,
  setRoomState,
  setUpdateSettings,
  skipUpdate,
  startFresh,
  startUpdate,
  stopTurn,
  thirdPartyNotices,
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
  about: "",
  prompt: "",
  isModerator: false,
  worktree: false,
  permissionPreset: "full_auto",
  contextPolicy: null,
  compactThreshold: null,
};

const SPEC: NewRoom = {
  fullAuto: false,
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
      about: "",
      prompt: "",
      isModerator: false,
      worktree: false,
      permissionPreset: "full_auto",
      contextPolicy: null,
      compactThreshold: null,
    },
  ],
  baseBranch: null,
  settings: DEFAULT_ROOM_SETTINGS,
  moderator: null,
};
const DRAFT: MessageDraft = {
  to: ["impl"],
  body: "hello",
  kind: null,
  replyTo: null,
  urgent: false,
};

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
    adopt: null,
  };
  const decision = { action: "refuse", reason: "done" } as const;
  await updateRoom("r1", patch);
  await setRoomState("r1", "pause");
  await setRoomFullAuto("r1", true, false);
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
  // #665.
  await importTemplateFile();
  await exportTemplateFile("t1");
  await roomTemplate("r1");
  await inspectRepo("/repo");
  await worktreeStatus("m1");
  await deleteWorktree("m1", true);
  await listModels("p", false);
  // M3 (docs/design-m3.md, section 13.1).
  const answer = { kind: "deny", reason: "no" } as const;
  const settings: AgentSettings = {
    role: "r",
    about: "",
    prompt: "",
    model: null,
    effort: null,
    permissionPreset: "ask",
    contextPolicy: "manual",
    compactThreshold: 80,
  };
  const defaults: AgentDefaults = {
    permissionPreset: "edit_worktree",
    workerPolicy: "compact",
    moderatorPolicy: "restart",
    compactThreshold: 75,
    worktree: true,
    roles: {},
  };
  await listApprovals();
  await answerApproval("a1", answer);
  await listApprovalRules("m1");
  await revokeApprovalRule("a2");
  await compactMember("m1", "keep");
  await restartMember("m1");
  await stopTurn("m1");
  await startFresh("m1");
  await editMember("m1", settings, "edit_worktree");
  await getMemberSettings("m1");
  await listSessions("r1", "p");
  await describeSession("p", "s1");
  await readTranscript("m1", "t1", 20);
  await getAgentDefaults();
  await setAgentDefaults(defaults, "ask");
  // M4 (docs/design-m4.md, section 14.1).
  const providerSettings = { apiKeyFallback: { p: true } };
  const notifications = {
    approval: true,
    agentError: false,
    guardrail: true,
    quiet: false,
    apiKeyRoute: true,
  };
  await chooseCliPath("p");
  await clearCliPath("p");
  await getProviderSettings();
  await setProviderSettings(providerSettings);
  await setApiKeyFallback("p", true);
  await getRoomDefaults();
  await setRoomDefaults(DEFAULT_ROOM_SETTINGS);
  await getNotificationSettings();
  await setNotificationSettings(notifications);
  await sendTestNotification();
  await getDataInfo();
  await revealDataDir("logs");
  await exportRoom("r1", "markdown");
  await deleteRoom("r1");
  // Issue #370.
  await getRepoTrust("/repo");
  await setRepoTrust("/repo", true);
  // M5 (docs/design-m5.md, section 9.1).
  const moderator: NewModerator = {
    name: "moderator",
    settings: {
      provider: "p",
      model: null,
      effort: null,
      about: "",
      prompt: "route the work",
      contextPolicy: null,
      compactThreshold: null,
    },
  };
  await setModerator("r1", moderator);
  // #459 (docs/design-agent-view.md, section 4.1).
  await getAgent("m1");
  await readTurn("m1", "t1", null);
  await readTurn("m1", "t1", 4);
  await readTurnRow("m1", "t1", 2);
  await sendOpenPart("m1");
  // The updater (docs/design-updater.md, section 4.2).
  await getUpdateStatus();
  await checkForUpdate();
  await startUpdate();
  await confirmUpdate("when_idle");
  await cancelUpdate();
  await skipUpdate("0.3.0");
  await dismissUpdateResult();
  await openReleasePage();
  await setUpdateSettings(false);
  await deleteDatabaseCopies();
  // Phone issue 0.2 (docs/design-phone.md, sections 5.4, 6.5 and 15).
  await readTranscript("m1", null, null, 2048);
  await readTurn("m1", "t1", null, 2048);
  await getRemoteAccess();
  await setRemoteAccess({ kind: "stay_awake", value: "never" });
  await beginPairing();
  await cancelPairing();
  await revokePhone("k1");
  await listFolders({ path: null });
  // #605: the notices file of the package.
  await thirdPartyNotices();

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
    { cmd: "set_room_full_auto", args: { roomId: "r1", on: true, expected: false } },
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
    { cmd: "import_template_file", args: {} },
    { cmd: "export_template_file", args: { id: "t1" } },
    { cmd: "room_template", args: { roomId: "r1" } },
    { cmd: "inspect_repo", args: { path: "/repo" } },
    { cmd: "worktree_status", args: { memberId: "m1" } },
    { cmd: "delete_worktree", args: { memberId: "m1", force: true } },
    { cmd: "list_models", args: { provider: "p", refresh: false } },
    { cmd: "list_approvals", args: {} },
    { cmd: "answer_approval", args: { approvalId: "a1", answer } },
    { cmd: "list_approval_rules", args: { memberId: "m1" } },
    { cmd: "revoke_approval_rule", args: { ruleId: "a2" } },
    { cmd: "compact_member", args: { memberId: "m1", keep: "keep" } },
    { cmd: "restart_member", args: { memberId: "m1" } },
    { cmd: "stop_turn", args: { memberId: "m1" } },
    { cmd: "start_fresh", args: { memberId: "m1" } },
    { cmd: "edit_member", args: { memberId: "m1", settings, expectedPreset: "edit_worktree" } },
    { cmd: "get_member_settings", args: { memberId: "m1" } },
    { cmd: "list_sessions", args: { roomId: "r1", provider: "p" } },
    { cmd: "describe_session", args: { provider: "p", sessionId: "s1" } },
    { cmd: "read_transcript", args: { memberId: "m1", beforeTurnId: "t1", limit: 20 } },
    { cmd: "get_agent_defaults", args: {} },
    { cmd: "set_agent_defaults", args: { defaults, expectedPreset: "ask" } },
    { cmd: "choose_cli_path", args: { provider: "p" } },
    { cmd: "clear_cli_path", args: { provider: "p" } },
    { cmd: "get_provider_settings", args: {} },
    { cmd: "set_provider_settings", args: { settings: providerSettings } },
    { cmd: "set_api_key_fallback", args: { provider: "p", on: true } },
    { cmd: "get_room_defaults", args: {} },
    { cmd: "set_room_defaults", args: { settings: DEFAULT_ROOM_SETTINGS } },
    { cmd: "get_notification_settings", args: {} },
    { cmd: "set_notification_settings", args: { settings: notifications } },
    { cmd: "send_test_notification", args: {} },
    { cmd: "get_data_info", args: {} },
    { cmd: "reveal_data_dir", args: { which: "logs" } },
    { cmd: "export_room", args: { roomId: "r1", format: "markdown" } },
    { cmd: "delete_room", args: { roomId: "r1" } },
    { cmd: "get_repo_trust", args: { path: "/repo" } },
    { cmd: "set_repo_trust", args: { path: "/repo", trusted: true } },
    { cmd: "set_moderator", args: { roomId: "r1", moderator } },
    { cmd: "get_agent", args: { memberId: "m1" } },
    { cmd: "read_turn", args: { memberId: "m1", turnId: "t1", afterIdx: null } },
    { cmd: "read_turn", args: { memberId: "m1", turnId: "t1", afterIdx: 4 } },
    { cmd: "read_turn_row", args: { memberId: "m1", turnId: "t1", idx: 2 } },
    { cmd: "send_open_part", args: { memberId: "m1" } },
    { cmd: "get_update_status", args: {} },
    { cmd: "check_for_update", args: {} },
    { cmd: "start_update", args: {} },
    { cmd: "confirm_update", args: { when: "when_idle" } },
    { cmd: "cancel_update", args: {} },
    { cmd: "skip_update", args: { version: "0.3.0" } },
    { cmd: "dismiss_update_result", args: {} },
    { cmd: "open_release_page", args: {} },
    { cmd: "set_update_settings", args: { autoCheck: false } },
    { cmd: "delete_database_copies", args: {} },
    {
      cmd: "read_transcript",
      args: { memberId: "m1", beforeTurnId: null, limit: null, resultPreviewBytes: 2048 },
    },
    {
      cmd: "read_turn",
      args: { memberId: "m1", turnId: "t1", afterIdx: null, resultPreviewBytes: 2048 },
    },
    { cmd: "get_remote_access", args: {} },
    { cmd: "set_remote_access", args: { change: { kind: "stay_awake", value: "never" } } },
    { cmd: "begin_pairing", args: {} },
    { cmd: "cancel_pairing", args: {} },
    { cmd: "revoke_phone", args: { key: "k1" } },
    { cmd: "list_folders", args: { query: { path: null } } },
    { cmd: "third_party_notices", args: {} },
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
