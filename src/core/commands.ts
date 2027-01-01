// Typed wrappers for the Tauri commands in src-tauri/src/commands/. The UI
// calls the core only through these functions (docs/design.md, section 8.2).
//
// Tauri reads the arguments of a command by their camelCase names: the Rust
// argument `room_id` is `roomId` here.

import type { AgentDefaults } from "../bindings/AgentDefaults";
import type { AgentHeader } from "../bindings/AgentHeader";
import type { AgentSettings } from "../bindings/AgentSettings";
import type { AppInfo } from "../bindings/AppInfo";
import type { ApprovalAnswer } from "../bindings/ApprovalAnswer";
import type { ApprovalId } from "../bindings/ApprovalId";
import type { ApprovalRuleView } from "../bindings/ApprovalRuleView";
import type { ApprovalView } from "../bindings/ApprovalView";
import type { ConfirmWhen } from "../bindings/ConfirmWhen";
import type { DataInfo } from "../bindings/DataInfo";
import type { DecisionDraft } from "../bindings/DecisionDraft";
import type { ExportFormat } from "../bindings/ExportFormat";
import type { ExportReceipt } from "../bindings/ExportReceipt";
import type { FolderPage } from "../bindings/FolderPage";
import type { FolderQuery } from "../bindings/FolderQuery";
import type { MemberId } from "../bindings/MemberId";
import type { MemberView } from "../bindings/MemberView";
import type { MessageDraft } from "../bindings/MessageDraft";
import type { MessageView } from "../bindings/MessageView";
import type { ModelOptions } from "../bindings/ModelOptions";
import type { NewMember } from "../bindings/NewMember";
import type { NewModerator } from "../bindings/NewModerator";
import type { NewRoom } from "../bindings/NewRoom";
import type { NotificationSettings } from "../bindings/NotificationSettings";
import type { PermissionPreset } from "../bindings/PermissionPreset";
import type { PostReceipt } from "../bindings/PostReceipt";
import type { ProviderId } from "../bindings/ProviderId";
import type { ProviderSettings } from "../bindings/ProviderSettings";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RemoteAccessChange } from "../bindings/RemoteAccessChange";
import type { RemoteAccessView } from "../bindings/RemoteAccessView";
import type { RepoInfo } from "../bindings/RepoInfo";
import type { RepoTrustInfo } from "../bindings/RepoTrustInfo";
import type { RoomAction } from "../bindings/RoomAction";
import type { RoomEventView } from "../bindings/RoomEventView";
import type { RoomId } from "../bindings/RoomId";
import type { RoomPatch } from "../bindings/RoomPatch";
import type { RoomSettings } from "../bindings/RoomSettings";
import type { RoomSnapshot } from "../bindings/RoomSnapshot";
import type { RoomSummary } from "../bindings/RoomSummary";
import type { RoomTemplate } from "../bindings/RoomTemplate";
import type { SessionId } from "../bindings/SessionId";
import type { SessionOption } from "../bindings/SessionOption";
import type { TemplateFile } from "../bindings/TemplateFile";
import type { TemplateId } from "../bindings/TemplateId";
import type { TemplateSummary } from "../bindings/TemplateSummary";
import type { TranscriptEvent } from "../bindings/TranscriptEvent";
import type { TranscriptTurn } from "../bindings/TranscriptTurn";
import type { TurnId } from "../bindings/TurnId";
import type { UpdateStatus } from "../bindings/UpdateStatus";
import type { WorktreeStatus } from "../bindings/WorktreeStatus";
import { toCoreError } from "./errors";
import { type InvokeArgs, transport } from "./transport";

/**
 * The names of the Tauri commands. Keep them equal to src-tauri/src/command_list.rs.
 * A test checks it. Keep one entry on each line, in alphabetical order.
 */
export const COMMANDS = {
  addMember: "add_member",
  answerApproval: "answer_approval",
  answerClose: "answer_close",
  appInfo: "app_info",
  beginPairing: "begin_pairing",
  cancelPairing: "cancel_pairing",
  cancelUpdate: "cancel_update",
  checkForUpdate: "check_for_update",
  chooseCliPath: "choose_cli_path",
  clearCliPath: "clear_cli_path",
  compactMember: "compact_member",
  confirmUpdate: "confirm_update",
  continueMessage: "continue_message",
  createRoom: "create_room",
  decideMessage: "decide_message",
  deleteDatabaseCopies: "delete_database_copies",
  deleteRoom: "delete_room",
  deleteTemplate: "delete_template",
  deleteWorktree: "delete_worktree",
  describeSession: "describe_session",
  dismissUpdateResult: "dismiss_update_result",
  editMember: "edit_member",
  exportRoom: "export_room",
  exportTemplateFile: "export_template_file",
  getAgent: "get_agent",
  getAgentDefaults: "get_agent_defaults",
  getDataInfo: "get_data_info",
  getMemberSettings: "get_member_settings",
  getNotificationSettings: "get_notification_settings",
  getProviderSettings: "get_provider_settings",
  getRemoteAccess: "get_remote_access",
  getRepoTrust: "get_repo_trust",
  getRoom: "get_room",
  getRoomDefaults: "get_room_defaults",
  getTemplate: "get_template",
  getUpdateStatus: "get_update_status",
  importTemplateFile: "import_template_file",
  inspectRepo: "inspect_repo",
  listApprovalRules: "list_approval_rules",
  listApprovals: "list_approvals",
  listFolders: "list_folders",
  listModels: "list_models",
  listProviders: "list_providers",
  listRooms: "list_rooms",
  listSessions: "list_sessions",
  listTemplates: "list_templates",
  markRoomRead: "mark_room_read",
  openReleasePage: "open_release_page",
  postMessage: "post_message",
  readMessages: "read_messages",
  readRoomEvents: "read_room_events",
  readTranscript: "read_transcript",
  readTurn: "read_turn",
  readTurnRow: "read_turn_row",
  removeMember: "remove_member",
  restartMember: "restart_member",
  retryMember: "retry_member",
  revealDataDir: "reveal_data_dir",
  revokeApprovalRule: "revoke_approval_rule",
  revokePhone: "revoke_phone",
  roomTemplate: "room_template",
  saveTemplate: "save_template",
  sendOpenPart: "send_open_part",
  sendTestNotification: "send_test_notification",
  setAgentDefaults: "set_agent_defaults",
  setApiKeyFallback: "set_api_key_fallback",
  setModerator: "set_moderator",
  setNotificationSettings: "set_notification_settings",
  setProviderSettings: "set_provider_settings",
  setRemoteAccess: "set_remote_access",
  setRepoTrust: "set_repo_trust",
  setRoomDefaults: "set_room_defaults",
  setRoomFullAuto: "set_room_full_auto",
  setRoomState: "set_room_state",
  setUpdateSettings: "set_update_settings",
  skipUpdate: "skip_update",
  startFresh: "start_fresh",
  startUpdate: "start_update",
  stopTurn: "stop_turn",
  thirdPartyNotices: "third_party_notices",
  updateRoom: "update_room",
  worktreeStatus: "worktree_status",
} as const;

type CommandName = (typeof COMMANDS)[keyof typeof COMMANDS];

/** Calls a Tauri command. Rejects with a `CoreError`. */
async function call<T>(command: CommandName, args?: InvokeArgs): Promise<T> {
  try {
    return await transport.call<T>(command, args ?? {});
  } catch (reason: unknown) {
    throw toCoreError(reason);
  }
}

/** Returns the facts about the app. Waits until the core has started. */
export function appInfo(): Promise<AppInfo> {
  return call<AppInfo>(COMMANDS.appInfo);
}

/**
 * Returns the status of each provider. With `refresh: true` the core finds and
 * checks each CLI again first.
 */
export function listProviders(refresh: boolean): Promise<ProviderStatus[]> {
  return call<ProviderStatus[]>(COMMANDS.listProviders, { refresh });
}

/** Returns each room. */
export function listRooms(): Promise<RoomSummary[]> {
  return call<RoomSummary[]>(COMMANDS.listRooms);
}

/**
 * Makes a room in the state `running`, with the human and the agents. Rejects
 * with the kind `invalid` when the user can correct the spec.
 */
export function createRoom(spec: NewRoom): Promise<RoomSnapshot> {
  return call<RoomSnapshot>(COMMANDS.createRoom, { spec });
}

/** Returns a room with its members. Rejects with `not_found` for an unknown room. */
export function getRoom(roomId: RoomId): Promise<RoomSnapshot> {
  return call<RoomSnapshot>(COMMANDS.getRoom, { roomId });
}

/**
 * Returns the messages with `seq > afterSeq`, in order. With `afterSeq: null`,
 * the last `limit` messages. The core returns at most 200 messages.
 */
export function readMessages(
  roomId: RoomId,
  afterSeq: number | null,
  limit: number | null,
): Promise<MessageView[]> {
  return call<MessageView[]>(COMMANDS.readMessages, { roomId, afterSeq, limit });
}

/** Posts a message as the human. Rejects with `invalid` when the user can correct the draft. */
export function postMessage(roomId: RoomId, draft: MessageDraft): Promise<PostReceipt> {
  return call<PostReceipt>(COMMANDS.postMessage, { roomId, draft });
}

/** Starts a member in the state `error` again. */
export async function retryMember(memberId: MemberId): Promise<void> {
  await call<null>(COMMANDS.retryMember, { memberId });
}

// ---- M2 (docs/design-m2.md, section 11.1) ----

/** Changes the brief or the guardrail settings of a room. */
export function updateRoom(roomId: RoomId, patch: RoomPatch): Promise<RoomSummary> {
  return call<RoomSummary>(COMMANDS.updateRoom, { roomId, patch });
}

/**
 * Turns the room switch "Full auto for every agent" on or off (#500). `expected`
 * is the value that the form loaded: the core refuses with the kind `conflict`
 * when the stored value differs, and writes nothing.
 */
export function setRoomFullAuto(
  roomId: RoomId,
  on: boolean,
  expected: boolean,
): Promise<RoomSummary> {
  return call<RoomSummary>(COMMANDS.setRoomFullAuto, { roomId, on, expected });
}

/** Pauses, resumes, closes or reopens a room. */
export function setRoomState(roomId: RoomId, action: RoomAction): Promise<RoomSummary> {
  return call<RoomSummary>(COMMANDS.setRoomState, { roomId, action });
}

/** Adds an agent to a room that is not closed. */
export function addMember(roomId: RoomId, member: NewMember): Promise<MemberView> {
  return call<MemberView>(COMMANDS.addMember, { roomId, member });
}

/** Removes an agent from its room. Its messages and its worktree stay. */
export async function removeMember(memberId: MemberId): Promise<void> {
  await call<null>(COMMANDS.removeMember, { memberId });
}

/** Moves the read `seq` of the human forward. It never moves back. */
export async function markRoomRead(roomId: RoomId, seq: number): Promise<void> {
  await call<null>(COMMANDS.markRoomRead, { roomId, seq });
}

/** Routes or dismisses a message that needs routing, as the human. */
export function decideMessage(
  roomId: RoomId,
  seq: number,
  decision: DecisionDraft,
): Promise<PostReceipt> {
  return call<PostReceipt>(COMMANDS.decideMessage, { roomId, seq, decision });
}

/** Delivers a message that the depth cap held, at depth 0. */
export function continueMessage(roomId: RoomId, seq: number): Promise<PostReceipt> {
  return call<PostReceipt>(COMMANDS.continueMessage, { roomId, seq });
}

/** Accepts or declines the close proposal of the moderator. */
export function answerClose(roomId: RoomId, accept: boolean): Promise<RoomSummary> {
  return call<RoomSummary>(COMMANDS.answerClose, { roomId, accept });
}

/**
 * Returns the room events with `id > afterId`, in order. With `beforeId`, the
 * last `limit` events with `id < beforeId` (an older page). With neither, the
 * last `limit` events. Not both. The core returns at most 200 events.
 */
export function readRoomEvents(
  roomId: RoomId,
  afterId: number | null,
  beforeId: number | null,
  limit: number | null,
): Promise<RoomEventView[]> {
  return call<RoomEventView[]>(COMMANDS.readRoomEvents, { roomId, afterId, beforeId, limit });
}

/** Returns each room template. */
export function listTemplates(): Promise<TemplateSummary[]> {
  return call<TemplateSummary[]>(COMMANDS.listTemplates);
}

/** Returns one room template. Rejects with `not_found` for an unknown ID. */
export function getTemplate(id: TemplateId): Promise<RoomTemplate> {
  return call<RoomTemplate>(COMMANDS.getTemplate, { id });
}

/**
 * Saves a room template. With a name that exists, `replace: true` replaces it,
 * and `replace: false` rejects with `invalid`.
 */
export function saveTemplate(
  name: string,
  spec: NewRoom,
  replace: boolean,
): Promise<TemplateSummary> {
  return call<TemplateSummary>(COMMANDS.saveTemplate, { name, spec, replace });
}

/** Deletes a room template. */
export async function deleteTemplate(id: TemplateId): Promise<void> {
  await call<null>(COMMANDS.deleteTemplate, { id });
}

/**
 * Reads a template file that the user picks in the open panel of the core
 * (docs/design-template-files.md, section 11). The core writes nothing.
 * `null`: the user cancelled. Rejects with `invalid` for a file that is not
 * valid; the text names the field and the line.
 */
export function importTemplateFile(): Promise<TemplateFile | null> {
  return call<TemplateFile | null>(COMMANDS.importTemplateFile);
}

/**
 * Writes a template to a file that the user names in the save panel of the
 * core. The extension selects JSON, TOML or YAML. `null`: the user cancelled.
 */
export function exportTemplateFile(id: TemplateId): Promise<ExportReceipt | null> {
  return call<ExportReceipt | null>(COMMANDS.exportTemplateFile, { id });
}

/** Returns the spec of a room as a template spec (Save as template). */
export function roomTemplate(roomId: RoomId): Promise<NewRoom> {
  return call<NewRoom>(COMMANDS.roomTemplate, { roomId });
}

/** Returns the git state of a folder, for the New room wizard. */
export function inspectRepo(path: string): Promise<RepoInfo> {
  return call<RepoInfo>(COMMANDS.inspectRepo, { path });
}

/**
 * Returns the trust of the settings of the repository that holds a folder,
 * and the files of it that the CLIs load only when it is trusted (issue #370).
 */
export function getRepoTrust(path: string): Promise<RepoTrustInfo> {
  return call<RepoTrustInfo>(COMMANDS.getRepoTrust, { path });
}

/**
 * Writes the trust of the settings of the repository that holds a folder.
 * The agents get it at their next start (issue #370).
 */
export function setRepoTrust(path: string, trusted: boolean): Promise<RepoTrustInfo> {
  return call<RepoTrustInfo>(COMMANDS.setRepoTrust, { path, trusted });
}

/** Returns the branch, the commits ahead and the dirty flag of the worktree of a member. */
export function worktreeStatus(memberId: MemberId): Promise<WorktreeStatus> {
  return call<WorktreeStatus>(COMMANDS.worktreeStatus, { memberId });
}

/**
 * Removes the worktree of a removed member or of a member of a closed room. The
 * branch stays. A dirty worktree needs `force: true`.
 */
export async function deleteWorktree(memberId: MemberId, force: boolean): Promise<void> {
  await call<null>(COMMANDS.deleteWorktree, { memberId, force });
}

/**
 * Returns the models of a provider. With `refresh: true` the core reads them again.
 * M4: `fromFallback` tells that the models come from the catalog of the app
 * (docs/design-m4.md, section 5.4).
 */
export function listModels(provider: ProviderId, refresh: boolean): Promise<ModelOptions> {
  return call<ModelOptions>(COMMANDS.listModels, { provider, refresh });
}

// M3 (docs/design-m3.md, section 13.1).

/** Returns the open permission requests of all rooms, oldest first. */
export function listApprovals(): Promise<ApprovalView[]> {
  return call<ApprovalView[]>(COMMANDS.listApprovals);
}

/** Answers a permission request. A request that ended rejects with `invalid`. */
export async function answerApproval(
  approvalId: ApprovalId,
  answer: ApprovalAnswer,
): Promise<void> {
  await call<null>(COMMANDS.answerApproval, { approvalId, answer });
}

/** Returns the "Always allow" rules of a member. */
export function listApprovalRules(memberId: MemberId): Promise<ApprovalRuleView[]> {
  return call<ApprovalRuleView[]>(COMMANDS.listApprovalRules, { memberId });
}

/** Removes an "Always allow" rule. */
export async function revokeApprovalRule(ruleId: ApprovalId): Promise<void> {
  await call<null>(COMMANDS.revokeApprovalRule, { ruleId });
}

/** Queues a compaction of an agent, with the "what to keep" text. */
export async function compactMember(memberId: MemberId, keep: string | null): Promise<void> {
  await call<null>(COMMANDS.compactMember, { memberId, keep });
}

/** Queues a restart with handoff of an agent. */
export async function restartMember(memberId: MemberId): Promise<void> {
  await call<null>(COMMANDS.restartMember, { memberId });
}

/** Stops the running turn of an agent. */
export async function stopTurn(memberId: MemberId): Promise<void> {
  await call<null>(COMMANDS.stopTurn, { memberId });
}

/** Starts a new session for an agent in `error`. */
export async function startFresh(memberId: MemberId): Promise<void> {
  await call<null>(COMMANDS.startFresh, { memberId });
}

/**
 * Replaces the settings of an agent. `expectedPreset` is the preset that the
 * form loaded: the core gives `conflict` and writes nothing when the stored
 * preset differs (docs/design-phone.md, section 11.2).
 */
export function editMember(
  memberId: MemberId,
  settings: AgentSettings,
  expectedPreset: PermissionPreset,
): Promise<MemberView> {
  return call<MemberView>(COMMANDS.editMember, { memberId, settings, expectedPreset });
}

/** Returns the current settings of an agent, with its prompt (the Edit dialog). */
export function getMemberSettings(memberId: MemberId): Promise<AgentSettings> {
  return call<AgentSettings>(COMMANDS.getMemberSettings, { memberId });
}

/** Returns the sessions of a provider in the repository folder of a room. */
export function listSessions(roomId: RoomId, provider: ProviderId): Promise<SessionOption[]> {
  return call<SessionOption[]>(COMMANDS.listSessions, { roomId, provider });
}

/** Returns one session of a provider by its ID. */
export function describeSession(
  provider: ProviderId,
  sessionId: SessionId,
): Promise<SessionOption> {
  return call<SessionOption>(COMMANDS.describeSession, { provider, sessionId });
}

/**
 * Returns the last turns of a member before `beforeTurnId`, newest last.
 * `resultPreviewBytes` (at most 16 KiB, the default) cuts each tool result of
 * the page (docs/design-phone.md, section 6.5).
 */
export function readTranscript(
  memberId: MemberId,
  beforeTurnId: TurnId | null,
  limit: number | null,
  resultPreviewBytes?: number,
): Promise<TranscriptTurn[]> {
  return call<TranscriptTurn[]>(COMMANDS.readTranscript, {
    memberId,
    beforeTurnId,
    limit,
    ...(resultPreviewBytes === undefined ? {} : { resultPreviewBytes }),
  });
}

/** An agent and its room (docs/design-agent-view.md, section 4.1). */
export function getAgent(memberId: MemberId): Promise<AgentHeader> {
  return call<AgentHeader>(COMMANDS.getAgent, { memberId });
}

/**
 * One turn of a member with only the rows with `idx > afterIdx` (each
 * row when `afterIdx` is `null`). `resultPreviewBytes` as in `readTranscript`.
 */
export function readTurn(
  memberId: MemberId,
  turnId: TurnId,
  afterIdx: number | null,
  resultPreviewBytes?: number,
): Promise<TranscriptTurn> {
  return call<TranscriptTurn>(COMMANDS.readTurn, {
    memberId,
    turnId,
    afterIdx,
    ...(resultPreviewBytes === undefined ? {} : { resultPreviewBytes }),
  });
}

/**
 * #490: one whole row of a turn, for a row of `readTranscript` or `readTurn`
 * with `cutBytes`: these answers hold only the first part of a long tool
 * result.
 */
export function readTurnRow(
  memberId: MemberId,
  turnId: TurnId,
  idx: number,
): Promise<TranscriptEvent> {
  return call<TranscriptEvent>(COMMANDS.readTurnRow, { memberId, turnId, idx });
}

/**
 * #493: asks the core for the text that the agent writes now, from its start.
 * It comes as a `member://activity` with `whole`, in the order of the other
 * activities. With no such text, nothing comes.
 */
export async function sendOpenPart(memberId: MemberId): Promise<void> {
  await call<null>(COMMANDS.sendOpenPart, { memberId });
}

/** Returns the defaults for new agents. */
export function getAgentDefaults(): Promise<AgentDefaults> {
  return call<AgentDefaults>(COMMANDS.getAgentDefaults);
}

/**
 * Writes the defaults for new agents. `expectedPreset` is the preset that the
 * form loaded: the core gives `conflict` and writes nothing when the stored
 * preset differs (docs/design-phone.md, section 11.2).
 */
export function setAgentDefaults(
  defaults: AgentDefaults,
  expectedPreset: PermissionPreset,
): Promise<AgentDefaults> {
  return call<AgentDefaults>(COMMANDS.setAgentDefaults, { defaults, expectedPreset });
}

// ---- M4 (docs/design-m4.md, section 14.1) ----

/**
 * Opens a file panel in the core to choose the CLI of a provider. Returns the
 * chosen path, or `null` when the user cancelled. The UI never sends a path.
 */
export function chooseCliPath(provider: ProviderId): Promise<string | null> {
  return call<string | null>(COMMANDS.chooseCliPath, { provider });
}

/** Removes the CLI path setting of a provider: the core finds the CLI again. */
export async function clearCliPath(provider: ProviderId): Promise<void> {
  await call<null>(COMMANDS.clearCliPath, { provider });
}

/** Returns the provider settings (the API-key opt-in of each provider). */
export function getProviderSettings(): Promise<ProviderSettings> {
  return call<ProviderSettings>(COMMANDS.getProviderSettings);
}

/**
 * Writes the provider settings. Returns the statuses of the providers after the
 * release of the API-key route and a refresh (docs/design-m4.md, section 6.3).
 * The map replaces the stored one: a provider that the map does not name goes
 * off. The core refuses (`invalid`) a map that turns an opt-in on: use
 * `setApiKeyFallback` for that (issue #357).
 */
export function setProviderSettings(settings: ProviderSettings): Promise<ProviderStatus[]> {
  return call<ProviderStatus[]>(COMMANDS.setProviderSettings, { settings });
}

/**
 * Turns "Use my API key" of one provider on or off. The core changes only the
 * entry of this provider, under its lock of the provider settings. Returns the
 * statuses after the release of the API-key route (off) and a refresh
 * (docs/design-m4.md, section 6.3; issue #357).
 */
export function setApiKeyFallback(provider: ProviderId, on: boolean): Promise<ProviderStatus[]> {
  return call<ProviderStatus[]>(COMMANDS.setApiKeyFallback, { provider, on });
}

/**
 * M5 (docs/design-m5.md, sections 9.1 and 13.4): adds the moderator of a room
 * that has none, or replaces the settings of the moderator. The core sends
 * `room://member_added` or `room://member_changed`.
 */
export function setModerator(roomId: RoomId, moderator: NewModerator): Promise<MemberView> {
  return call<MemberView>(COMMANDS.setModerator, { roomId, moderator });
}

/** Returns the guardrail defaults for new rooms. */
export function getRoomDefaults(): Promise<RoomSettings> {
  return call<RoomSettings>(COMMANDS.getRoomDefaults);
}

/** Writes the guardrail defaults for new rooms. */
export async function setRoomDefaults(settings: RoomSettings): Promise<void> {
  await call<null>(COMMANDS.setRoomDefaults, { settings });
}

/** Returns the notification settings. */
export function getNotificationSettings(): Promise<NotificationSettings> {
  return call<NotificationSettings>(COMMANDS.getNotificationSettings);
}

/** Writes the notification settings. */
export async function setNotificationSettings(settings: NotificationSettings): Promise<void> {
  await call<null>(COMMANDS.setNotificationSettings, { settings });
}

/** Sends a test notification. */
export async function sendTestNotification(): Promise<void> {
  await call<null>(COMMANDS.sendTestNotification);
}

/** Returns the paths and the size of the data of the app. */
export function getDataInfo(): Promise<DataInfo> {
  return call<DataInfo>(COMMANDS.getDataInfo);
}

/**
 * Deletes each database copy that the updater made (docs/design-updater.md,
 * section 8.3). It takes no name and no path.
 */
export async function deleteDatabaseCopies(): Promise<void> {
  await call<null>(COMMANDS.deleteDatabaseCopies);
}

/** The folders that `revealDataDir` can show. */
export type DataDirKind = "database" | "logs";

/** Shows the database or the log folder in the file manager of the OS. */
export async function revealDataDir(which: DataDirKind): Promise<void> {
  await call<null>(COMMANDS.revealDataDir, { which });
}

/**
 * Exports a room. The core opens the save panel. Returns the written file, or
 * `null` when the user cancelled. Show the export warning first
 * (docs/design-m4.md, section 8.2).
 */
export function exportRoom(roomId: RoomId, format: ExportFormat): Promise<ExportReceipt | null> {
  return call<ExportReceipt | null>(COMMANDS.exportRoom, { roomId, format });
}

/** Deletes a closed room and its rows. The worktrees stay on disk. */
export async function deleteRoom(roomId: RoomId): Promise<void> {
  await call<null>(COMMANDS.deleteRoom, { roomId });
}

// The updater (docs/design-updater.md, section 4.2). Each command is
// desktop only. `update://changed` gives each change of the state.

/** Returns the state of the updater. Does not wait for the core. */
export function getUpdateStatus(): Promise<UpdateStatus> {
  return call<UpdateStatus>(COMMANDS.getUpdateStatus);
}

/** A check now. Refused when the switch is off or the build is not configured. */
export async function checkForUpdate(): Promise<void> {
  await call<null>(COMMANDS.checkForUpdate);
}

/** Starts the download of the offer. */
export async function startUpdate(): Promise<void> {
  await call<null>(COMMANDS.startUpdate);
}

/** The answer after the download: restart now, or when no agent works. */
export async function confirmUpdate(when: ConfirmWhen): Promise<void> {
  await call<null>(COMMANDS.confirmUpdate, { when });
}

/** Back to idle from a download, the question or the wait. The offer stays. */
export async function cancelUpdate(): Promise<void> {
  await call<null>(COMMANDS.cancelUpdate);
}

/** Hides the notice for this version. */
export async function skipUpdate(version: string): Promise<void> {
  await call<null>(COMMANDS.skipUpdate, { version });
}

/** Removes the result of the last install and the last error. */
export async function dismissUpdateResult(): Promise<void> {
  await call<null>(COMMANDS.dismissUpdateResult);
}

/** Opens the release page in the browser. The core has the URL. */
export async function openReleasePage(): Promise<void> {
  await call<null>(COMMANDS.openReleasePage);
}

/**
 * The text of the file with the licence notices of the third-party code in
 * the package of the app (#605). The core reads the file itself. A build with
 * no file rejects with `not_found`.
 */
export function thirdPartyNotices(): Promise<string> {
  return call<string>(COMMANDS.thirdPartyNotices);
}

/** The switch "Check for updates". */
export async function setUpdateSettings(autoCheck: boolean): Promise<void> {
  await call<null>(COMMANDS.setUpdateSettings, { autoCheck });
}

// Remote access (docs/design-phone.md, sections 5.4 and 9.1). Each command is
// desktop only. `remote://changed` gives each change of the state.

/** Returns the state of remote access. Does not wait for the core. */
export function getRemoteAccess(): Promise<RemoteAccessView> {
  return call<RemoteAccessView>(COMMANDS.getRemoteAccess);
}

/** One change of the settings of remote access. Returns the new state. */
export function setRemoteAccess(change: RemoteAccessChange): Promise<RemoteAccessView> {
  return call<RemoteAccessView>(COMMANDS.setRemoteAccess, { change });
}

/** Starts a pairing: a new code for 5 minutes. */
export function beginPairing(): Promise<RemoteAccessView> {
  return call<RemoteAccessView>(COMMANDS.beginPairing);
}

/** Ends the live pairing. Call it when the page closes. */
export function cancelPairing(): Promise<RemoteAccessView> {
  return call<RemoteAccessView>(COMMANDS.cancelPairing);
}

/** Removes a paired phone by its short key. */
export function revokePhone(key: string): Promise<RemoteAccessView> {
  return call<RemoteAccessView>(COMMANDS.revokePhone, { key });
}

/** The folders of a folder, or the roots (docs/design-phone.md, section 15). */
export function listFolders(query: FolderQuery): Promise<FolderPage> {
  return call<FolderPage>(COMMANDS.listFolders, { query });
}
