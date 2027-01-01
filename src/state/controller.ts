// The link between the reducer and the core. The controller keeps the state of
// the UI, feeds the reducer from the commands and the events, starts the reads
// that the state needs, and sends the actions of the user. It calls the core
// only through `CoreApi`, which is `src/core/commands.ts` and
// `src/core/events.ts` in the app and a fake in tests.
//
// The reads of the active room are one state machine (design 8.3):
//
//   room part   | read in flight      | error           | the controller then
//   ------------|---------------------|-----------------|---------------------------------
//   no room     | none                | none            | reads the room (get_room, read_messages)
//   no room     | room read           | -               | waits
//   no room     | none                | room error      | waits for `reload`
//   fresh       | -                   | -               | nothing
//   stale       | none                | none            | reads the missing messages
//   stale       | room or messages    | -               | waits; it checks again when the read ends
//   stale       | none                | messages error  | waits for `reload`
//
// The controller checks this table after each change of the state and after
// each read ends. It does not use a React render to see a change, so a
// change that a render would merge (for example `stale` true, then false,
// then true in one task) is never lost.
//
// Each part (providers, rooms, room) has at most one read in flight. A read
// that is asked for while one runs (a resync, `reload`) does not start a
// second read: it sets "again", and one more read starts when the read in
// flight ends. The read in flight can be older than the reason of the new
// read, so it does not count (design 8.2). Thus a storm of resyncs gives at
// most two reads of each part.
//
// A snapshot of the room replaces the message cache. A read of messages that
// was in flight when a snapshot arrived gives a page and an error that are
// older than the snapshot. The controller drops them (the room epoch).
//
// Several rooms (docs/design-m2.md, section 11.3): the controller keeps a
// cache of the active room only. `selectRoom` drops it, and the table above
// then reads the new room (`get_room`, `read_messages` and
// `read_room_events`, with the hold of events). An event of another room
// changes only its summary. While the active room shows and the window is
// visible, the controller calls `mark_room_read` with the last cached `seq`,
// at most once each `markReadIntervalMs`.
//
// Room events (docs/design-m2.md, section 11.3): the cache holds each room
// event that the timeline can show, with no gap. After a snapshot (outside
// the hold of events), and in `loadOlder` before its page of messages, the
// controller reads the pages of room events before the first cached event
// (`read_room_events` with `beforeId`) until the first cached event comes
// before the first message to show (`eventsMissing`).
//
// M3 (docs/design-m3.md, section 13.3):
//
// - Approvals are a part of their own, with a gate and one read at a time,
//   as the providers. `list_approvals` gives the open requests of all rooms,
//   and `approval://changed` changes one row. The start and each resync read
//   the list. An answer that fails reads the list again, so that the tray
//   shows what the store says: an answer can fail while the request is
//   still open.
// - The defaults for new agents are read at the start, at each resync and
//   when the settings page opens.
// - M4 (docs/design-m4.md, section 14.3): the provider settings, the room
//   defaults, the notification settings and the data info are read when the
//   settings page opens, and at a resync while it shows. Each save reads the
//   value again. `room://deleted` goes through the gate of the rooms.
//
// Two screens (docs/design-phone.md, section 11; phone issue 1.3):
//
// - `data://changed` names a part that changed with no event of its own.
//   The controller reads the parts of the state again: the defaults for new
//   agents, the room defaults and the templates at each change; the
//   notification settings and the provider settings only while the
//   settings page shows. For the parts that a component reads itself (the
//   trust of a repository, the "Always allow" rules, the worktrees) it adds
//   1 to the signal of the part (`dataSignals.ts`). A resync adds 1 to each
//   part.
// - `mark_room_read` goes only while a person can see the window: it has the
//   focus and had an input of the user in the last 2 minutes (11.2).
// - A room that another screen deletes while it shows gives the state
//   `roomDeleted`, and the UI says "This room was deleted.". A delete of this
//   screen gives no such state.
// - `edit_member` and `set_agent_defaults` carry the preset that the form
//   loaded. The core refuses a stale form with `conflict` (11.2); then the
//   controller reads the defaults again.

import type { AgentDefaults } from "../bindings/AgentDefaults";
import type { AgentSettings } from "../bindings/AgentSettings";
import type { AppInfo } from "../bindings/AppInfo";
import type { ApprovalAnswer } from "../bindings/ApprovalAnswer";
import type { ApprovalRuleView } from "../bindings/ApprovalRuleView";
import type { ApprovalView } from "../bindings/ApprovalView";
import type { DataInfo } from "../bindings/DataInfo";
import type { DataPart } from "../bindings/DataPart";
import type { DecisionDraft } from "../bindings/DecisionDraft";
import type { ExportFormat } from "../bindings/ExportFormat";
import type { ExportReceipt } from "../bindings/ExportReceipt";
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
import type { ProviderSettings } from "../bindings/ProviderSettings";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RepoInfo } from "../bindings/RepoInfo";
import type { RepoTrustInfo } from "../bindings/RepoTrustInfo";
import type { RoomAction } from "../bindings/RoomAction";
import type { RoomEventView } from "../bindings/RoomEventView";
import type { RoomPatch } from "../bindings/RoomPatch";
import type { RoomSettings } from "../bindings/RoomSettings";
import type { RoomSnapshot } from "../bindings/RoomSnapshot";
import type { RoomSummary } from "../bindings/RoomSummary";
import type { RoomTemplate } from "../bindings/RoomTemplate";
import type { SessionOption } from "../bindings/SessionOption";
import type { TemplateFile } from "../bindings/TemplateFile";
import type { TemplateSummary } from "../bindings/TemplateSummary";
import type { UpdateStatus } from "../bindings/UpdateStatus";
import type { WorktreeStatus } from "../bindings/WorktreeStatus";
import { COMMANDS } from "../core/commands";
import { CoreError, toCoreError } from "../core/errors";
import type { CoreEvent } from "../core/events";
import { platform } from "../core/platform";
import type { WizardApi } from "../features/wizard/api";
import { DATA_PARTS, signalData } from "./dataSignals";
import { EventGate } from "./gate";
import {
  type Action,
  eventsMissing,
  initialState,
  type ProviderChangeKind,
  pageRun,
  type ReadName,
  reduce,
  SETTINGS_READS,
  type SettingsRead,
  type SettingsValue,
  type SettingsValues,
  type UiState,
} from "./reducer";

/** The commands and the events that the UI uses. */
export type CoreApi = {
  appInfo(): Promise<AppInfo>;
  listProviders(refresh: boolean): Promise<ProviderStatus[]>;
  listRooms(): Promise<RoomSummary[]>;
  createRoom(spec: NewRoom): Promise<RoomSnapshot>;
  getRoom(roomId: string): Promise<RoomSnapshot>;
  readMessages(
    roomId: string,
    afterSeq: number | null,
    limit: number | null,
  ): Promise<MessageView[]>;
  postMessage(roomId: string, draft: MessageDraft): Promise<PostReceipt>;
  retryMember(memberId: string): Promise<void>;
  onCoreEvent(handler: (event: CoreEvent) => void): Promise<() => void>;
  // M2 (docs/design-m2.md, section 11.1).
  readRoomEvents(
    roomId: string,
    afterId: number | null,
    beforeId: number | null,
    limit: number | null,
  ): Promise<RoomEventView[]>;
  markRoomRead(roomId: string, seq: number): Promise<void>;
  setRoomState(roomId: string, action: RoomAction): Promise<RoomSummary>;
  updateRoom(roomId: string, patch: RoomPatch): Promise<RoomSummary>;
  /** #500: the room switch "Full auto for every agent". */
  setRoomFullAuto(roomId: string, on: boolean, expected: boolean): Promise<RoomSummary>;
  addMember(roomId: string, member: NewMember): Promise<MemberView>;
  removeMember(memberId: string): Promise<void>;
  /** M5 (docs/design-m5.md, sections 9.1 and 13.4). */
  setModerator(roomId: string, moderator: NewModerator): Promise<MemberView>;
  decideMessage(roomId: string, seq: number, decision: DecisionDraft): Promise<PostReceipt>;
  continueMessage(roomId: string, seq: number): Promise<PostReceipt>;
  answerClose(roomId: string, accept: boolean): Promise<RoomSummary>;
  listTemplates(): Promise<TemplateSummary[]>;
  getTemplate(id: string): Promise<RoomTemplate>;
  saveTemplate(name: string, spec: NewRoom, replace: boolean): Promise<TemplateSummary>;
  deleteTemplate(id: string): Promise<void>;
  /** #665: the core opens the open panel. `null`: the user cancelled. */
  importTemplateFile(): Promise<TemplateFile | null>;
  /** #665: the core opens the save panel. `null`: the user cancelled. */
  exportTemplateFile(id: string): Promise<ExportReceipt | null>;
  roomTemplate(roomId: string): Promise<NewRoom>;
  inspectRepo(path: string): Promise<RepoInfo>;
  worktreeStatus(memberId: string): Promise<WorktreeStatus>;
  deleteWorktree(memberId: string, force: boolean): Promise<void>;
  listModels(provider: string, refresh: boolean): Promise<ModelOptions>;
  // M3 (docs/design-m3.md, section 13.1).
  listApprovals(): Promise<ApprovalView[]>;
  answerApproval(approvalId: string, answer: ApprovalAnswer): Promise<void>;
  listApprovalRules(memberId: string): Promise<ApprovalRuleView[]>;
  revokeApprovalRule(ruleId: string): Promise<void>;
  compactMember(memberId: string, keep: string | null): Promise<void>;
  restartMember(memberId: string): Promise<void>;
  stopTurn(memberId: string): Promise<void>;
  startFresh(memberId: string): Promise<void>;
  /** Phone issue 1.3: `expectedPreset` is the preset that the form loaded. */
  editMember(
    memberId: string,
    settings: AgentSettings,
    expectedPreset: PermissionPreset,
  ): Promise<MemberView>;
  getMemberSettings(memberId: string): Promise<AgentSettings>;
  listSessions(roomId: string, provider: string): Promise<SessionOption[]>;
  describeSession(provider: string, sessionId: string): Promise<SessionOption>;
  getAgentDefaults(): Promise<AgentDefaults>;
  /** Phone issue 1.3: `expectedPreset` is the preset that the form loaded. */
  setAgentDefaults(
    defaults: AgentDefaults,
    expectedPreset: PermissionPreset,
  ): Promise<AgentDefaults>;
  // M4 (docs/design-m4.md, section 14.1).
  chooseCliPath(provider: string): Promise<string | null>;
  clearCliPath(provider: string): Promise<void>;
  getProviderSettings(): Promise<ProviderSettings>;
  /** `set_api_key_fallback` (issue #357): the core changes one entry only. */
  setApiKeyFallback(provider: string, on: boolean): Promise<ProviderStatus[]>;
  getRoomDefaults(): Promise<RoomSettings>;
  setRoomDefaults(settings: RoomSettings): Promise<void>;
  getNotificationSettings(): Promise<NotificationSettings>;
  setNotificationSettings(settings: NotificationSettings): Promise<void>;
  sendTestNotification(): Promise<void>;
  getDataInfo(): Promise<DataInfo>;
  revealDataDir(which: "database" | "logs"): Promise<void>;
  exportRoom(roomId: string, format: ExportFormat): Promise<ExportReceipt | null>;
  deleteRoom(roomId: string): Promise<void>;
  // Issue #370 (docs/design-m4.md, section 20.5).
  getRepoTrust(path: string): Promise<RepoTrustInfo>;
  setRepoTrust(path: string, trusted: boolean): Promise<RepoTrustInfo>;
  /** The updater (docs/design-updater.md, section 4.2). */
  getUpdateStatus(): Promise<UpdateStatus>;
  /** Section 8.3: deletes the database copies. */
  deleteDatabaseCopies(): Promise<void>;
};

/** The options of `CoreActions.createRoom`. */
export type CreateRoomOptions = {
  /** Asked at the answer: `true` shows the new room, `false` keeps the view. */
  show?: () => boolean;
};

/** The actions of the user. Each one rejects with a `CoreError`. */
export type CoreActions = {
  /**
   * Makes the room and shows it. With `options.show`, the room shows only
   * when `show()` gives `true` at the answer (the phone: the wizard that sent
   * the create is still open). Else the room only goes in the list.
   */
  createRoom(spec: NewRoom, options?: CreateRoomOptions): Promise<RoomSnapshot>;
  /** Posts a message as the human to the room that the UI shows. */
  postMessage(draft: MessageDraft): Promise<PostReceipt>;
  retryMember(memberId: string): Promise<void>;
  /** Finds and checks each CLI again. */
  refreshProviders(): Promise<void>;
  /** Does each read again that failed. It never rejects: the state holds the errors. */
  reload(): Promise<void>;
  /**
   * Reads the page of messages before the oldest cached message and puts it
   * before that message, then the room events of those messages. Rejects with
   * a `CoreError`. The timeline shows the error near its control.
   */
  loadOlder(): Promise<void>;
  /**
   * Shows a room (the sidebar). Another room drops the cache of the active
   * room and reads the new room. It never rejects.
   */
  selectRoom(roomId: string): void;
  /**
   * Tells if the chat of a room is on the screen. It is not there while the
   * view "Agents" shows: a new message is then not read
   * (docs/design-m2.md, 11.3). A room shows its chat until this call says
   * something else.
   */
  setChatShown(roomId: string, shown: boolean): void;
  /** Shows the New room wizard and reads the templates. */
  openWizard(): void;
  /** Shows the active room again. */
  closeWizard(): void;
  /** The calls of the wizard. `saveTemplate` and `deleteTemplate` then read the templates again. */
  wizardApi: WizardApi;
  // The actions of a room (docs/design-m2.md, sections 5.6 and 11.5). Each
  // one names its room, so that a switch of the room during the call does not
  // change its target. The core sends the changes as events.
  setRoomState(roomId: string, action: RoomAction): Promise<void>;
  updateRoom(roomId: string, patch: RoomPatch): Promise<void>;
  /**
   * #500: turns the room switch "Full auto for every agent" on or off.
   * `expected` is the value that the form loaded. Rejects with a `CoreError`
   * of the kind `conflict` when the core has another value.
   */
  setRoomFullAuto(roomId: string, on: boolean, expected: boolean): Promise<void>;
  decideMessage(roomId: string, seq: number, decision: DecisionDraft): Promise<void>;
  continueMessage(roomId: string, seq: number): Promise<void>;
  answerClose(roomId: string, accept: boolean): Promise<void>;
  addMember(roomId: string, member: NewMember): Promise<void>;
  removeMember(memberId: string): Promise<void>;
  /**
   * M5 (docs/design-m5.md, section 15.7): adds the moderator of a room that has
   * none, or replaces its settings. The core sends the member events.
   */
  setModerator(roomId: string, moderator: NewModerator): Promise<void>;
  deleteWorktree(memberId: string, force: boolean): Promise<void>;
  /** Saves the spec of the room as a template (`room_template`, then `save_template`). */
  saveRoomTemplate(roomId: string, name: string, replace: boolean): Promise<void>;
  inspectRepo(path: string): Promise<RepoInfo>;
  listModels(provider: string, refresh: boolean): Promise<ModelOptions>;
  worktreeStatus(memberId: string): Promise<WorktreeStatus>;
  // M3 (docs/design-m3.md, sections 13.1 and 13.3).
  /**
   * Answers a permission request. When the core refuses the answer, the
   * controller reads `list_approvals` again before it rejects, so that the
   * state shows what the store says: the request can be still open (the
   * record of an earlier answer failed) or closed.
   */
  answerApproval(approvalId: string, answer: ApprovalAnswer): Promise<void>;
  listApprovalRules(memberId: string): Promise<ApprovalRuleView[]>;
  revokeApprovalRule(ruleId: string): Promise<void>;
  compactMember(memberId: string, keep: string | null): Promise<void>;
  restartMember(memberId: string): Promise<void>;
  stopTurn(memberId: string): Promise<void>;
  startFresh(memberId: string): Promise<void>;
  /**
   * Replaces the settings of an agent. `expectedPreset` is the preset that
   * the form loaded (`getMemberSettings`). Rejects with a `CoreError` of the
   * kind `conflict` when the core has another preset (docs/design-phone.md,
   * section 11.2).
   */
  editMember(
    memberId: string,
    settings: AgentSettings,
    expectedPreset: PermissionPreset,
  ): Promise<void>;
  /** The current settings of an agent, with its prompt (the Edit dialog). */
  getMemberSettings(memberId: string): Promise<AgentSettings>;
  listSessions(roomId: string, provider: string): Promise<SessionOption[]>;
  describeSession(provider: string, sessionId: string): Promise<SessionOption>;
  /** Shows the settings page and reads the defaults again. */
  openSettings(): void;
  /** Shows the active room again. */
  closeSettings(): void;
  /**
   * Writes the defaults for new agents. The state then holds the saved value.
   * `expectedPreset` is the preset of the defaults that the form loaded. A
   * `conflict` (another screen changed the preset) reads the defaults again
   * before it rejects.
   */
  saveAgentDefaults(defaults: AgentDefaults, expectedPreset: PermissionPreset): Promise<void>;
  // M4 (docs/design-m4.md, sections 9 and 14). After each save the
  // controller reads the value of the core again: the UI holds no source of
  // truth.
  //
  // A change of the provider settings (issue 5.1): `setApiKeyFallback`,
  // `chooseCliPath` and `clearCliPath`. One runs at a time in the app
  // (`UiState.providerChange`); a call while one runs rejects with
  // `invalid` and sends nothing.
  /** The core opens a file panel for the CLI of a provider. `providers://changed` gives the new status. */
  chooseCliPath(provider: string): Promise<void>;
  /** Removes the CLI path setting of a provider. */
  clearCliPath(provider: string): Promise<void>;
  /**
   * Turns the API-key opt-in of one provider on or off (docs/design-m4.md,
   * section 6.3). It reads the settings from the core, changes only this
   * provider, and writes them, so that no write carries an old value of
   * another provider. A failed first read sends nothing and rejects. The
   * answer replaces the provider statuses. After the write, also after an
   * error, it reads the settings again; a failed read leaves its error in
   * `settingsErrors.providerSettings`.
   */
  setApiKeyFallback(provider: string, on: boolean): Promise<void>;
  /** Removes the last result of a provider change from the state (`UiState.providerChange`). */
  dismissProviderResult(provider: string): void;
  /** Writes the guardrail defaults for new rooms. */
  saveRoomDefaults(settings: RoomSettings): Promise<void>;
  /** Writes the notification toggles. */
  saveNotificationSettings(settings: NotificationSettings): Promise<void>;
  sendTestNotification(): Promise<void>;
  /** Shows the database or the log folder in the file manager of the OS. */
  revealDataDir(which: "database" | "logs"): Promise<void>;
  /**
   * Deletes the database copies of the updater (docs/design-updater.md,
   * section 8.3). Then it reads `dataInfo` again, also after an error: the
   * core can delete some copies and then fail.
   */
  deleteDatabaseCopies(): Promise<void>;
  /** Exports a room. `null`: the user cancelled the save panel. Show the warning first. */
  exportRoom(roomId: string, format: ExportFormat): Promise<ExportReceipt | null>;
  /** Deletes a closed room. `room://deleted` removes it from the state. */
  deleteRoom(roomId: string): Promise<void>;
  /** Removes `roomDeleted` from the state: the user read "This room was deleted.". */
  dismissRoomDeleted(): void;
  /**
   * Issue #370: the trust of the settings of the repository of a folder. The
   * record is in the core; the part that shows it reads it again.
   */
  getRepoTrust(path: string): Promise<RepoTrustInfo>;
  setRepoTrust(path: string, trusted: boolean): Promise<RepoTrustInfo>;
};

/** The error of a change of the provider settings while another one runs (issue 5.1). */
export const PROVIDER_CHANGE_RUNS =
  "Another change of the provider settings runs. Wait until it ends, then try again.";

/** The most messages that one `read_messages` call returns (design 8.2). */
export const READ_LIMIT = 200;

/**
 * The most room events that one `read_room_events` call returns
 * (docs/design-m2.md, 11.1). It must equal `READ_ROOM_EVENTS_LIMIT` of the
 * core (`src-tauri/src/commands/moderation.rs`): a page with fewer events is
 * the first page of the room (`eventsFromStart`).
 */
export const ROOM_EVENTS_LIMIT = 200;

export type CoreController = CoreActions & {
  getState(): UiState;
  /** Calls `listener` after each change of the state. Returns the function that stops it. */
  subscribe(listener: () => void): () => void;
  /** Listens to the events, then reads. Returns the function that stops the listeners. */
  start(): () => void;
  /**
   * Reads each snapshot again: the providers, the rooms, and the room and the
   * last messages of the active room (design 8.2). The controller calls it on
   * `core://resync`, and the hook when the window comes back to the front. A
   * read in flight does not count: one more read of that part starts after
   * it. The events that arrive during the reads are held and applied after
   * them. The promise resolves when the last read of each part ends. It never
   * rejects: the state holds the errors.
   */
  resync(): Promise<void>;
};

export type ControllerOptions = {
  /** The page size of `read_messages` after a gap and for older pages. Tests use a small value. */
  readLimit?: number;
  /**
   * The most pages (of `readLimit` messages) of older messages that a room
   * snapshot keeps before its page and reads again (design 8.3). Default 2.
   */
  keepOlderPages?: number;
  /**
   * The page size of `read_room_events`. Default `ROOM_EVENTS_LIMIT`, the most
   * that the core returns: a page with fewer events is the first page of the
   * room. Tests use a small value.
   */
  eventLimit?: number;
  /** The shortest time between two `mark_room_read` calls. Default 1000 ms (docs/design-m2.md, 11.3). */
  markReadIntervalMs?: number;
  /**
   * `true` when a person can see the window (docs/design-phone.md, section
   * 11.2). Default: the window is visible, has the focus, and had an input of
   * the user in the last `PRESENCE_MS`; `true` with no DOM. With the default,
   * the controller listens to the inputs of the window while it runs.
   */
  canSee?: () => boolean;
};

/** The default of `markReadIntervalMs`. */
export const MARK_READ_INTERVAL_MS = 1000;

/** A person can see the window up to 2 minutes after an input (docs/design-phone.md, section 11.2). */
export const PRESENCE_MS = 2 * 60 * 1000;

/** The inputs of the user that tell that a person is at the window. */
const INPUT_EVENTS = ["keydown", "pointerdown", "pointermove", "wheel", "touchstart"] as const;

/** The default of `keepOlderPages`. */
export const KEEP_OLDER_PAGES = 2;

/** The part of the state that an event changes. */
type Domain = "providers" | "rooms" | "room" | "approvals";

function domainOf(event: CoreEvent): Domain | null {
  switch (event.name) {
    case "core://ready":
    case "core://resync":
    // The full state of the updater: the newest event wins.
    case "update://changed":
    // Phone issue 0.2: no state of the UI holds these parts yet. Issue 1.3
    // reads a part again on data://changed; the settings page of remote
    // access listens to remote://changed itself.
    case "data://changed":
    case "remote://changed":
      return null;
    case "approval://changed":
      return "approvals";
    case "providers://changed":
      return "providers";
    case "room://changed":
    case "room://deleted":
      return "rooms";
    case "member://changed":
    case "member://activity":
    case "message://appended":
    case "room://event":
      return "room";
  }
}

/** One read of a part at a time, and "again" when a new read is asked for meanwhile. */
type PartRead = { running: Promise<void> | null; again: boolean };

export function createCoreController(
  api: CoreApi,
  options: ControllerOptions = {},
): CoreController {
  const readLimit = options.readLimit ?? READ_LIMIT;
  const keepOlderLimit = (options.keepOlderPages ?? KEEP_OLDER_PAGES) * readLimit;
  const eventLimit = Math.min(options.eventLimit ?? ROOM_EVENTS_LIMIT, ROOM_EVENTS_LIMIT);
  const markReadInterval = options.markReadIntervalMs ?? MARK_READ_INTERVAL_MS;
  /** The time of the last input of the user (the default of `canSee`). */
  let lastInput = Number.NEGATIVE_INFINITY;
  const canSee =
    options.canSee ??
    (() =>
      typeof document === "undefined" ||
      (document.visibilityState === "visible" &&
        document.hasFocus() &&
        Date.now() - lastInput <= PRESENCE_MS));
  let state = initialState;
  const listeners = new Set<() => void>();
  // One gate for each part of the state, so that a slow read of one part
  // does not hold back the events of another part.
  const gates: Record<Domain, EventGate<CoreEvent>> = {
    providers: new EventGate(),
    rooms: new EventGate(),
    room: new EventGate(),
    approvals: new EventGate(),
  };
  const reads: Record<Domain, PartRead> = {
    providers: { running: null, again: false },
    rooms: { running: null, again: false },
    room: { running: null, again: false },
    approvals: { running: null, again: false },
  };
  /** The token of the `start` call whose listeners exist. `null`: no reads start by themselves. */
  let live: object | null = null;
  let readingMessages: string | null = null;
  /** The count of `update://changed` events. A read of the status drops its result when it changed. */
  let updateEvents = 0;
  let readingOlder: Promise<void> | null = null;
  /** Goes up at each snapshot of the room. A messages read of an older epoch is dropped. */
  let roomEpoch = 0;
  /**
   * The range of `seq` of the older messages that `loadOlder` put in the cache
   * and that are still in it, or `null` (design 8.3, "older pages"). Messages
   * that came live are never in it. A snapshot keeps the cached messages from
   * `max(from, pageFirst - keepOlderLimit)` up to its page only while that
   * window still holds a message of this range; the live messages between
   * the range and the page then stay as the bridge. When the page moves past
   * the range (live messages), the window holds none of it, and the snapshot
   * keeps nothing.
   */
  let loaded: { from: number; to: number } | null = null;
  /**
   * The error of the room read that came from `readOlderEvents` after its
   * snapshot, or `null`. A later `readOlderEvents` that fills the cache
   * clears it (docs/design-m2.md, 11.3).
   */
  let eventsError: CoreError | null = null;
  /**
   * The providers can come from `list_providers(false)` and from a refresh at
   * the same time. Each read takes a ticket, and an older result that arrives
   * late is dropped.
   */
  let providersTicket = 0;
  let providersApplied = 0;
  /** A change of the provider settings runs (`providerChangeOnly`). */
  let providerChanging = false;
  /**
   * The summary of a room comes from `list_rooms`, from a snapshot of the
   * room and from `room://changed`, and two reads can overlap. Each value has
   * a time on the `rooms` gate: the number of its event, or the mark of its
   * read. A value that is older than the time of the summary that the UI
   * has does not replace it.
   */
  const roomTimes = new Map<string, number>();
  /**
   * Each snapshot read (a room read, `create_room`) takes a ticket in the
   * order of its call. A snapshot with an older ticket than the last applied
   * snapshot of its room is dropped: the newer one already holds its values
   * (for example `create_room` that answers after a room read).
   */
  let snapshotTicket = 0;
  const appliedSnapshot = new Map<string, number>();
  /** The count of `create_room` calls that wait. */
  let creating = 0;
  /** A resync came while `create_room` waited: read the room after its snapshot. */
  let roomAfterCreate = false;
  /** The time of the last `mark_room_read` call, and the timer of the next one. */
  let lastMarkRead = Number.NEGATIVE_INFINITY;
  let markReadTimer: ReturnType<typeof setTimeout> | null = null;
  /**
   * The `seq` of the last `mark_room_read` call of each room, until the core
   * answers. The summary then carries it as `readSeq`.
   */
  const sentRead = new Map<string, number>();
  /** The room whose chat does not show (`setChatShown`). `null`: the chat of the active room shows. */
  let chatHidden: string | null = null;
  /** The rooms that this screen deletes: their `room://deleted` gives no `roomDeleted`. */
  const deleting = new Set<string>();
  /** The templates read: a later read wins. */
  let templatesTicket = 0;
  let templatesApplied = 0;
  /** The defaults read and save: a later call wins. */
  let defaultsTicket = 0;
  let defaultsApplied = 0;
  /** Each M4 settings read and save takes a ticket of its part: a later call wins. */
  const settingsTickets: Record<SettingsRead, { next: number; applied: number }> = {
    providerSettings: { next: 0, applied: 0 },
    notificationSettings: { next: 0, applied: 0 },
    roomDefaults: { next: 0, applied: 0 },
    dataInfo: { next: 0, applied: 0 },
  };

  function roomIsNewer(roomId: string, time: number): boolean {
    return (roomTimes.get(roomId) ?? -1) > time;
  }

  /**
   * Puts a room in the list, and does not show it: a create that ended after
   * its wizard went (`CoreActions.createRoom` with `show`). With no active
   * room, the `room://changed` of the room would make it active and show it
   * in place of each view, also Settings (see `reduceRoomChanged`). So with
   * no active room, the room always goes in with the list: the list makes it
   * the active room and keeps the view (review of PR #608, P2-C). Its own
   * `room://changed` events, which the gate holds until this call ends, then
   * only change its summary.
   */
  function listQuietly(summary: RoomSummary, time: number): void {
    if (roomIsNewer(summary.id, time) && state.rooms[summary.id] !== undefined) {
      return;
    }
    if (!roomIsNewer(summary.id, time)) {
      roomTimes.set(summary.id, time);
    }
    if (state.activeRoomId === null) {
      dispatch({ type: "rooms", rooms: [...Object.values(state.rooms), summary] });
    } else {
      dispatch({ type: "event", event: { name: "room://changed", payload: summary } });
    }
  }

  function dispatch(action: Action): void {
    if (action.type === "snapshot") {
      roomEpoch += 1;
    }
    const next = reduce(state, action);
    if (next === state) {
      return;
    }
    const previous = state;
    state = next;
    for (const listener of listeners) {
      listener();
    }
    if (previous.view !== "wizard" && state.view === "wizard" && live !== null) {
      void readTemplates();
    }
    if (previous.view !== "settings" && state.view === "settings" && live !== null) {
      void readAgentDefaults();
      void readSettings();
    }
    followUp();
    markRead();
  }

  /** Reads the defaults for new agents. A later read or save wins. */
  function readAgentDefaults(): Promise<void> {
    const ticket = ++defaultsTicket;
    return track("agentDefaults", async () => {
      const defaults = await api.getAgentDefaults();
      if (ticket > defaultsApplied) {
        defaultsApplied = ticket;
        dispatch({ type: "agentDefaults", defaults });
      }
    });
  }

  /** The read of each M4 settings part. */
  const settingsReaders: { [Read in SettingsRead]: () => Promise<SettingsValues[Read]> } = {
    providerSettings: () => api.getProviderSettings(),
    notificationSettings: () => api.getNotificationSettings(),
    roomDefaults: () => api.getRoomDefaults(),
    dataInfo: () => api.getDataInfo(),
  };

  /** Applies a value of an M4 settings part when no later read or save was applied. */
  function applySettings(ticket: number, value: SettingsValue): void {
    const tickets = settingsTickets[value.read];
    if (ticket > tickets.applied) {
      tickets.applied = ticket;
      dispatch({ type: "settingsValue", value });
    }
  }

  /** Reads one M4 settings part. It never rejects: the state holds the error. */
  async function readSettingsPart(read: SettingsRead): Promise<void> {
    try {
      await readSettingsValue(read);
    } catch {
      // The state holds the error.
    }
  }

  /** Reads one M4 settings part, and gives its value. Rejects with a `CoreError`; the state also holds it. */
  async function readSettingsValue<Read extends SettingsRead>(
    read: Read,
  ): Promise<SettingsValues[Read]> {
    const ticket = ++settingsTickets[read].next;
    dispatch({ type: "settingsError", read, error: null });
    try {
      const value = (await settingsReaders[read]()) as SettingsValues[Read];
      applySettings(ticket, { read, value } as SettingsValue);
      return value;
    } catch (reason: unknown) {
      const error = toCoreError(reason);
      if (ticket >= settingsTickets[read].next) {
        dispatch({ type: "settingsError", read, error });
      }
      throw error;
    }
  }

  /**
   * Runs one change of the provider settings (issue 5.1). A second change
   * while one runs rejects with `invalid` and sends nothing: no request
   * waits in a queue with a value from before the first change.
   */
  async function providerChangeOnly(
    provider: string,
    kind: ProviderChangeKind,
    run: () => Promise<void>,
  ): Promise<void> {
    if (providerChanging) {
      throw new CoreError("invalid", PROVIDER_CHANGE_RUNS);
    }
    providerChanging = true;
    dispatch({ type: "providerChangeStart", provider, kind });
    let error: CoreError | null = null;
    try {
      await run();
    } catch (reason: unknown) {
      error = toCoreError(reason);
      throw error;
    } finally {
      providerChanging = false;
      // The result stays in the state, also when the settings page closed
      // during the change (review of PR #354, round 2, P2-1).
      dispatch({ type: "providerChangeEnd", provider, kind, error });
    }
  }

  /**
   * Reads each M4 settings part (the settings page opens, a resync on that
   * page). The start and each other resync read only the room defaults.
   */
  async function readSettings(): Promise<void> {
    await Promise.all(SETTINGS_READS.map((read) => readSettingsPart(read)));
  }

  /**
   * Calls `mark_room_read` with the last cached `seq` of the active room,
   * while the chat of the room shows and a person can see the window
   * (`canSee`), at most once
   * each `markReadInterval` (docs/design-m2.md, 11.3). A call that comes too soon
   * waits for a timer. A failed call is tried again at the next change of the
   * state after the interval.
   */
  function markRead(): void {
    if (live === null || markReadTimer !== null) {
      return;
    }
    const roomId = state.activeRoomId;
    const seq = state.room?.messages.at(-1)?.seq;
    if (
      roomId === null ||
      seq === undefined ||
      state.view !== "room" ||
      chatHidden === roomId ||
      !canSee()
    ) {
      return;
    }
    const read = state.rooms[roomId]?.readSeq ?? 0;
    const sent = sentRead.get(roomId);
    if (seq <= Math.max(read, sent ?? 0)) {
      return;
    }
    const wait = lastMarkRead + markReadInterval - Date.now();
    if (wait > 0) {
      markReadTimer = setTimeout(() => {
        markReadTimer = null;
        markRead();
      }, wait);
      return;
    }
    lastMarkRead = Date.now();
    sentRead.set(roomId, seq);
    api.markRoomRead(roomId, seq).catch(() => {
      // The read position is not important enough for an error on the
      // screen. Forget the call, so that a later check sends it again.
      if (sentRead.get(roomId) === seq) {
        if (sent === undefined) {
          sentRead.delete(roomId);
        } else {
          sentRead.set(roomId, sent);
        }
      }
    });
  }

  /** Reads the templates. Two reads can overlap: the later one wins. */
  function readTemplates(): Promise<void> {
    const ticket = ++templatesTicket;
    return track("templates", async () => {
      const templates = await api.listTemplates();
      if (ticket > templatesApplied) {
        templatesApplied = ticket;
        dispatch({ type: "templates", templates });
      }
    });
  }

  /** Starts the read that the state needs now (the table at the top of this file). */
  function followUp(): void {
    const roomId = state.activeRoomId;
    if (
      live === null ||
      roomId === null ||
      reads.room.running !== null ||
      readingMessages !== null
    ) {
      return;
    }
    if (state.room === null) {
      if (state.readErrors.room === null) {
        void readPart("room");
      }
      return;
    }
    if (state.room.stale && state.readErrors.messages === null) {
      void readMissing(roomId);
    }
  }

  function onEvent(event: CoreEvent): void {
    if (event.name === "core://resync") {
      void resync();
      return;
    }
    if (event.name === "data://changed") {
      onDataChanged(event.payload.part);
      return;
    }
    if (event.name === "update://changed") {
      updateEvents += 1;
    }
    const domain = domainOf(event);
    if (domain === null) {
      dispatch({ type: "event", event });
      return;
    }
    const index = gates[domain].mark();
    if (gates[domain].pass(event)) {
      applyEvent(index, event);
    }
  }

  /**
   * Reads the state of the updater (docs/design-updater.md, section 4.2).
   * An `update://changed` that arrives during the read is newer, so the
   * result is then dropped. A failed read changes nothing: the next event
   * gives the state.
   */
  async function readUpdateStatus(): Promise<void> {
    // Each update command is desktop only (section 4.2): the phone never
    // sends it, at the start, at a resync or at a reload.
    if (!platform.canRun(COMMANDS.getUpdateStatus)) {
      return;
    }
    const seen = updateEvents;
    try {
      const status = await api.getUpdateStatus();
      if (updateEvents === seen) {
        dispatch({ type: "update", status });
      }
    } catch {
      // The status is not a part with a read error: the settings group shows
      // the state that the next event gives.
    }
  }

  /**
   * `data://changed` (docs/design-phone.md, section 11.1): reads the part
   * again when the state holds it and a page needs it now, and gives the
   * signal of the part to the components that read it themselves.
   */
  function onDataChanged(part: DataPart): void {
    signalData([part]);
    if (live === null) {
      return;
    }
    switch (part) {
      case "agent_defaults":
        void readAgentDefaults();
        return;
      case "room_defaults":
        // The wizard fills a new room with them, also with no settings page.
        void readSettingsPart("roomDefaults");
        return;
      case "notifications":
        if (state.view === "settings") void readSettingsPart("notificationSettings");
        return;
      case "providers":
        if (state.view === "settings") void readSettingsPart("providerSettings");
        return;
      case "templates":
        // The wizard and Save as template of the members panel use them.
        void readTemplates();
        return;
      case "repo_trust":
      case "approval_rules":
      case "worktrees":
        // The component that shows the part reads it (`useDataRevision`).
        return;
    }
  }

  /** Applies an event with its number on its gate. */
  function applyEvent(index: number, event: CoreEvent): void {
    if (event.name === "room://changed") {
      roomTimes.set(event.payload.id, index);
    }
    let deletedHere: { roomId: string; name: string } | null = null;
    if (event.name === "room://deleted") {
      const roomId = event.payload.roomId;
      const mine = deleting.delete(roomId);
      if (roomId === state.activeRoomId) {
        // The cache of the room goes, as at a change of the room (`selectRoom`):
        // a read of its messages in flight is then old.
        roomEpoch += 1;
        loaded = null;
        // Another screen deleted the room that this screen shows (11.2).
        if (!mine && state.view === "room") {
          deletedHere = { roomId, name: state.rooms[roomId]?.name ?? "" };
        }
      }
    }
    dispatch({ type: "event", event });
    if (deletedHere !== null) {
      dispatch({ type: "roomDeleted", ...deletedHere });
    }
  }

  /**
   * Runs `read` while the gates of `domains` hold the events of their part.
   * Then gives the held events to the reducer, after the result of the read.
   */
  async function gated<T>(domains: Domain[], read: () => Promise<T>): Promise<T> {
    for (const domain of domains) {
      gates[domain].open();
    }
    try {
      return await read();
    } finally {
      for (const domain of domains) {
        for (const { index, event } of gates[domain].closeWithIndex()) {
          applyEvent(index, event);
        }
      }
    }
  }

  async function track(read: ReadName, run: () => Promise<void>): Promise<void> {
    dispatch({ type: "reading", read });
    try {
      await run();
    } catch (reason: unknown) {
      dispatch({ type: "readFailed", read, error: toCoreError(reason) });
    }
  }

  /** Reads the providers. A refresh and a plain read can overlap: the newer one wins. */
  async function readProviders(refresh: boolean): Promise<void> {
    const ticket = ++providersTicket;
    await gated(["providers"], async () => {
      const mark = gates.providers.mark();
      const providers = await api.listProviders(refresh);
      if (ticket > providersApplied) {
        providersApplied = ticket;
        dispatch({ type: "providers", providers });
        gates.providers.drop(mark, () => true);
      }
    });
  }

  /**
   * Applies a snapshot of a room, unless a newer snapshot of that room was
   * applied before. Returns `false` when it drops the snapshot. Then drops
   * the held events that it covers: each room, member and message event of
   * that room that arrived before the read was sent. Live activity is not in
   * a snapshot, so it stays held. `events` is the last page of
   * `read_room_events`: with fewer than `eventLimit` events, it holds the
   * first room event of the room.
   */
  function applySnapshot(
    snapshot: RoomSnapshot,
    messages: MessageView[],
    events: RoomEventView[],
    marks: { rooms: number; room: number; ticket: number },
    keepOlderFrom: number | null = null,
  ): boolean {
    const roomId = snapshot.room.id;
    if ((appliedSnapshot.get(roomId) ?? -1) > marks.ticket) {
      return false;
    }
    appliedSnapshot.set(roomId, marks.ticket);
    // A newer summary of this room (from `list_rooms` or an event) stays.
    const current = state.rooms[roomId];
    const fresh =
      roomIsNewer(roomId, marks.rooms) && current !== undefined
        ? { ...snapshot, room: current }
        : snapshot;
    if (!roomIsNewer(roomId, marks.rooms)) {
      roomTimes.set(roomId, marks.rooms);
    }
    dispatch({
      type: "snapshot",
      snapshot: fresh,
      messages,
      events,
      eventsFromStart: events.length < eventLimit,
      keepOlderFrom,
    });
    gates.rooms.drop(
      marks.rooms,
      (event) => event.name === "room://changed" && event.payload.id === roomId,
    );
    gates.room.drop(
      marks.room,
      (event) =>
        (event.name === "member://changed" ||
          event.name === "message://appended" ||
          event.name === "room://event") &&
        event.payload.roomId === roomId,
    );
    return true;
  }

  /** The marks and the ticket of a snapshot read. Take them just before the call. */
  function roomMarks(): { rooms: number; room: number; ticket: number } {
    snapshotTicket += 1;
    return { rooms: gates.rooms.mark(), room: gates.room.mark(), ticket: snapshotTicket };
  }

  /** One read of a part. */
  function readOnce(part: Domain): Promise<void> {
    switch (part) {
      case "providers":
        return track("providers", () => readProviders(false));
      case "approvals":
        // The list replaces the rows. A held event that arrived before the
        // read was sent is older than the list, so it is dropped. The other
        // held events come after the list, in order.
        return track("approvals", () =>
          gated(["approvals"], async () => {
            const mark = gates.approvals.mark();
            const approvals = await api.listApprovals();
            dispatch({ type: "approvals", approvals });
            gates.approvals.drop(mark, () => true);
          }),
        );
      case "rooms":
        return track("rooms", () =>
          gated(["rooms"], async () => {
            const mark = gates.rooms.mark();
            const listed = await api.listRooms();
            // A newer summary of a room (from a snapshot or an event) stays.
            const rooms = listed.map((room) => {
              const current = state.rooms[room.id];
              if (roomIsNewer(room.id, mark) && current !== undefined) {
                return current;
              }
              roomTimes.set(room.id, mark);
              return room;
            });
            // A room that the list does not hold stays when its summary is
            // newer than the list (for example a room of `create_room` whose
            // commit came after the list was read).
            const listedIds = new Set(listed.map((room) => room.id));
            for (const room of Object.values(state.rooms)) {
              if (!listedIds.has(room.id) && roomIsNewer(room.id, mark)) {
                rooms.push(room);
              }
            }
            dispatch({ type: "rooms", rooms });
            gates.rooms.drop(mark, (event) => event.name === "room://changed");
          }),
        );
      case "room": {
        const roomId = state.activeRoomId;
        if (roomId === null) {
          return Promise.resolve();
        }
        // The snapshot also writes the summary of the room, so the `rooms`
        // gate also holds: a newer `room://changed` then wins.
        return track("room", async () => {
          let applied = false;
          await gated(["rooms", "room"], async () => {
            const marks = roomMarks();
            const [snapshot, messages, events] = await Promise.all([
              api.getRoom(roomId),
              api.readMessages(roomId, null, null),
              api.readRoomEvents(roomId, null, null, eventLimit),
            ]);
            if (state.activeRoomId !== roomId) {
              // The UI shows another room now. This snapshot is not for it.
              return;
            }
            // Keep the older pages that the user loaded, at most
            // `keepOlderLimit` messages before the page (design 8.3).
            const pageFirst = pageRun(messages, roomId)[0]?.seq;
            const range = loaded;
            const windowStart =
              range === null || pageFirst === undefined
                ? null
                : Math.max(range.from, pageFirst - keepOlderLimit);
            const keepFrom =
              range !== null && windowStart !== null && windowStart <= range.to
                ? windowStart
                : null;
            if (applySnapshot(snapshot, messages, events, marks, keepFrom)) {
              applied = true;
              const first = state.room?.messages[0]?.seq;
              if (
                range !== null &&
                first !== undefined &&
                pageFirst !== undefined &&
                first < pageFirst
              ) {
                loaded = { from: first, to: Math.min(range.to, pageFirst - 1) };
                await refreshKept(roomId, first, pageFirst);
              } else {
                loaded = null;
              }
            }
          });
          if (applied) {
            // The room events of the cached messages. These reads need no
            // hold of events (`readOlderEvents`), so they run after the gate.
            // Their error is the error of the room read, until a later
            // `readOlderEvents` fills the cache.
            try {
              await readOlderEvents(roomId);
            } catch (reason: unknown) {
              eventsError = toCoreError(reason);
              throw eventsError;
            }
          }
        });
      }
    }
  }

  /**
   * After a snapshot that kept older cached messages (`first` to the page
   * before `pageFirst`), reads them again in pages, so that none keeps a lost
   * change. The kept part has at most `keepOlderLimit` messages, so one room
   * read makes at most `keepOlderPages` of these reads. It runs inside the
   * gated room read, so the held events still come after it.
   */
  async function refreshKept(roomId: string, first: number, pageFirst: number): Promise<void> {
    const epoch = roomEpoch;
    let afterSeq = first - 1;
    while (afterSeq < pageFirst - 1) {
      const limit = Math.min(readLimit, pageFirst - 1 - afterSeq);
      const mark = gates.room.mark();
      const list = await api.readMessages(roomId, afterSeq, limit);
      if (roomEpoch !== epoch || state.activeRoomId !== roomId) {
        return;
      }
      dispatch({ type: "refresh", roomId, messages: list });
      // The held events of these messages that arrived before the read are older.
      const top = afterSeq + limit;
      const from = afterSeq;
      gates.room.drop(
        mark,
        (event) =>
          event.name === "message://appended" &&
          event.payload.roomId === roomId &&
          event.payload.seq > from &&
          event.payload.seq <= top,
      );
      const last = list.at(-1)?.seq ?? afterSeq;
      if (last <= afterSeq) {
        throw new CoreError("internal", `The messages after #${afterSeq} are missing.`);
      }
      afterSeq = last;
    }
  }

  /**
   * `eventsMissing` of the active room, also for the messages from
   * `firstSeq` when it is lower than the first cached message.
   */
  function olderEventsMissing(firstSeq?: number): boolean {
    const room = state.room;
    if (room === null) {
      return false;
    }
    const floor = Math.min(firstSeq ?? Number.POSITIVE_INFINITY, room.messages[0]?.seq ?? 1);
    return eventsMissing(room, floor);
  }

  /**
   * Clears the error of the room read when it came from `readOlderEvents`
   * after a snapshot, and the cache now holds the room events.
   */
  function clearEventsError(): void {
    if (eventsError !== null && state.readErrors.room === eventsError) {
      dispatch({ type: "reading", read: "room" });
    }
    eventsError = null;
  }

  /**
   * Reads the pages of room events before the first cached event until the
   * cache holds each room event that the timeline can show (`eventsMissing`
   * is `false`; docs/design-m2.md, 11.3). `firstSeq`: also each room event
   * of the messages from this `seq` (a page that `loadOlder` reads next). Each page is the last events before
   * the first cached event, so it joins the cache with no gap and no
   * duplicate. Live events only go after the cache, so no hold is needed. A
   * snapshot or a switch of the room during a read drops its page.
   */
  async function readOlderEvents(roomId: string, firstSeq?: number): Promise<void> {
    for (;;) {
      const room = state.room;
      if (state.activeRoomId !== roomId || room === null) {
        return;
      }
      const first = room.events[0];
      if (first === undefined || !olderEventsMissing(firstSeq)) {
        clearEventsError();
        return;
      }
      const epoch = roomEpoch;
      const list = await api.readRoomEvents(roomId, null, first.id, eventLimit);
      if (roomEpoch !== epoch || state.activeRoomId !== roomId) {
        return;
      }
      if (state.room?.events[0]?.id !== first.id) {
        // Another read put its page first meanwhile. Check again.
        continue;
      }
      dispatch({
        type: "olderEvents",
        roomId,
        events: list,
        fromStart: list.length < eventLimit,
      });
      // Each read must move the first cached event, or reach the first event
      // of the room. A full page that does neither comes from a core that
      // does not agree with itself.
      const now = state.room;
      if (now !== null && now.events[0]?.id === first.id && !now.eventsFromStart) {
        throw new CoreError("internal", `The room events before #${first.id} are missing.`);
      }
    }
  }

  /**
   * Reads a part. When a read of that part runs, it sets "again" and gives
   * the promise of the run, which then reads one more time.
   */
  function readPart(part: Domain): Promise<void> {
    const read = reads[part];
    if (read.running !== null) {
      read.again = true;
      return read.running;
    }
    // Mark the part as running before the first step: the first step
    // dispatches `reading` at once, and `followUp` must then see the read.
    read.running = Promise.resolve();
    const run = (async () => {
      try {
        do {
          read.again = false;
          await readOnce(part);
        } while (read.again && live !== null);
      } finally {
        read.running = null;
        read.again = false;
      }
      followUp();
    })();
    read.running = run;
    return run;
  }

  async function readMissing(roomId: string): Promise<void> {
    if (readingMessages !== null) {
      return;
    }
    readingMessages = roomId;
    const epoch = roomEpoch;
    try {
      await track("messages", () =>
        gated(["room"], async () => {
          for (;;) {
            if (state.activeRoomId !== roomId || state.room === null || roomEpoch !== epoch) {
              return;
            }
            const afterSeq = state.room.messages.at(-1)?.seq ?? 0;
            let list: MessageView[];
            try {
              list = await api.readMessages(roomId, afterSeq, readLimit);
            } catch (reason: unknown) {
              if (roomEpoch !== epoch) {
                // A snapshot replaced the cache meanwhile: this error is old.
                return;
              }
              throw reason;
            }
            if (roomEpoch !== epoch) {
              // A snapshot replaced the cache meanwhile: this page is old.
              return;
            }
            const last = list.at(-1)?.seq ?? afterSeq;
            // A page with fewer items than the limit is the last page. A page
            // that does not go past `afterSeq` is also the last.
            const complete = list.length < readLimit || last <= afterSeq;
            dispatch({ type: "messages", roomId, messages: list, complete });
            // Each read must move the end of the cache, or close the gap. A
            // page that does neither (for example a full page that does not
            // join the cache) comes from a core that does not agree with
            // itself. Stop with an error and let the user read again. Thus
            // the count of reads is at most the count of missing messages
            // plus one.
            const end = state.room?.messages.at(-1)?.seq ?? 0;
            if (end <= afterSeq && (state.room?.stale === true || !complete)) {
              throw new CoreError("internal", `The messages after #${afterSeq} are missing.`);
            }
            if (complete) {
              return;
            }
          }
        }),
      );
    } finally {
      readingMessages = null;
      followUp();
    }
  }

  async function resync(): Promise<void> {
    if (live === null) {
      return;
    }
    // Each part can have changed with no event (docs/design-phone.md,
    // section 11.2): each component that shows a part reads it again.
    signalData(DATA_PARTS);
    const all: Promise<void>[] = [
      readPart("providers"),
      readPart("rooms"),
      readPart("approvals"),
      readAgentDefaults(),
      readTemplates(),
    ];
    // The updater (docs/design-updater.md, U7): a build with no
    // `plugins.updater` sends no `update://changed`, so a resync reads it.
    // Only after the start of the core, so that the status has the stored
    // switch.
    if (state.core.state === "ready") {
      all.push(readUpdateStatus());
    }
    if (state.view === "settings") {
      all.push(readSettings());
    } else {
      // The wizard fills a new room with the room defaults, so they are read
      // as the defaults for new agents are (docs/design-m4.md, section 9).
      all.push(readSettingsPart("roomDefaults"));
    }
    if (state.activeRoomId !== null) {
      all.push(readPart("room"));
    }
    if (creating > 0) {
      // `create_room` gives a snapshot, so it is a read of the room that was
      // in flight when the resync came. It does not count (design 8.2).
      roomAfterCreate = true;
    }
    await Promise.all(all);
  }

  function loadOlder(): Promise<void> {
    if (readingOlder !== null) {
      return readingOlder;
    }
    const run = call(async () => {
      const roomId = state.activeRoomId;
      if (roomId === null) {
        return;
      }
      const epoch = roomEpoch;
      const first = state.room?.messages[0]?.seq;
      const limit = first !== undefined && first > 1 ? Math.min(readLimit, first - 1) : 0;
      // First the room events of the page, then the page: the page and its
      // events show together, and a failed read adds no message
      // (docs/design-m2.md, 11.3). With each message cached, this reads only
      // the missing room events.
      const firstSeq = first === undefined ? undefined : first - limit;
      if (olderEventsMissing(firstSeq)) {
        await readOlderEvents(roomId, firstSeq);
      }
      if (first === undefined || limit === 0 || roomEpoch !== epoch) {
        return;
      }
      await gated(["room"], async () => {
        const list = await api.readMessages(roomId, first - 1 - limit, limit);
        if (roomEpoch !== epoch) {
          // A snapshot replaced the cache meanwhile. The user can ask again.
          return;
        }
        dispatch({ type: "older", roomId, messages: list });
        const now = state.room?.messages[0]?.seq ?? first;
        if (now >= first) {
          throw new CoreError("internal", `The messages before #${first} are missing.`);
        }
        loaded = { from: now, to: loaded?.to ?? first - 1 };
      });
      // The page read above holds the room events of these messages. This
      // reads more only when the page differs from the one that it expected.
      await readOlderEvents(roomId);
    }).finally(() => {
      readingOlder = null;
    });
    readingOlder = run;
    return run;
  }

  function start(): () => void {
    const token = {};
    let stopped = false;
    // The default of `canSee`: each input of the user sets the time, and can
    // let a waiting `mark_room_read` go.
    const onInput = () => {
      lastInput = Date.now();
      markRead();
    };
    const inputs = options.canSee === undefined && typeof window !== "undefined";
    if (inputs) {
      for (const name of INPUT_EVENTS) {
        window.addEventListener(name, onInput, { capture: true, passive: true });
      }
      window.addEventListener("focus", onInput);
    }
    const listening = api.onCoreEvent((event) => {
      if (!stopped) {
        onEvent(event);
      }
    });
    // Listen first, then read: an event that the core sends before the
    // listeners exist is lost. Each command waits until the core has started.
    listening.then(
      () => {
        if (stopped) {
          return;
        }
        live = token;
        api.appInfo().then(
          (info) => {
            dispatch({ type: "core", core: { state: "ready", info } });
            // After the start of the core, so that the status has the
            // stored switch.
            if (!stopped) {
              void readUpdateStatus();
            }
          },
          (reason: unknown) =>
            dispatch({ type: "core", core: { state: "failed", error: toCoreError(reason) } }),
        );
        void readPart("providers");
        void readPart("rooms");
        void readPart("approvals");
        void readAgentDefaults();
        // The wizard fills a new room with the room defaults (docs/design-m4.md,
        // section 9). A failed read goes to `settingsErrors`, and only the
        // settings page shows it.
        void readSettingsPart("roomDefaults");
        // The members panel needs the template names (Save as template asks
        // before it replaces one), also before the wizard opens.
        void readTemplates();
      },
      (reason: unknown) => {
        if (!stopped) {
          dispatch({ type: "core", core: { state: "failed", error: toCoreError(reason) } });
        }
      },
    );
    return () => {
      stopped = true;
      if (inputs) {
        for (const name of INPUT_EVENTS) {
          window.removeEventListener(name, onInput, { capture: true });
        }
        window.removeEventListener("focus", onInput);
      }
      if (live === token) {
        live = null;
      }
      if (markReadTimer !== null) {
        clearTimeout(markReadTimer);
        markReadTimer = null;
      }
      listening.then(
        (stop) => stop(),
        () => undefined,
      );
    };
  }

  async function call<T>(run: () => Promise<T>): Promise<T> {
    try {
      return await run();
    } catch (reason: unknown) {
      throw toCoreError(reason);
    }
  }

  /** Calls the core and drops the result. The core sends the change as events. */
  async function act(run: () => Promise<unknown>): Promise<void> {
    await call(run);
  }

  function selectRoom(roomId: string): void {
    if (state.activeRoomId !== roomId) {
      // The cache of the old room goes. A read of its messages that is in
      // flight is then old, and the older pages that the user loaded go
      // with the cache.
      roomEpoch += 1;
      loaded = null;
    }
    dispatch({ type: "select", roomId });
  }

  function setChatShown(roomId: string, shown: boolean): void {
    chatHidden = shown ? null : roomId;
    markRead();
  }

  const wizardApi: WizardApi = {
    inspectRepo: (path) => call(() => api.inspectRepo(path)),
    getRepoTrust: (path) => call(() => api.getRepoTrust(path)),
    setRepoTrust: (path, trusted) => call(() => api.setRepoTrust(path, trusted)),
    listModels: (provider, refresh) => call(() => api.listModels(provider, refresh)),
    getTemplate: (id) => call(() => api.getTemplate(id)),
    saveTemplate: async (name, spec, replace) => {
      const saved = await call(() => api.saveTemplate(name, spec, replace));
      void readTemplates();
      return saved;
    },
    deleteTemplate: async (id) => {
      await call(() => api.deleteTemplate(id));
      void readTemplates();
    },
    importTemplateFile: () => call(() => api.importTemplateFile()),
    exportTemplateFile: (id) => call(() => api.exportTemplateFile(id)),
  };

  return {
    getState: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    start,
    resync,
    loadOlder,
    selectRoom,
    setChatShown,
    openWizard: () => dispatch({ type: "view", view: "wizard" }),
    closeWizard: () => dispatch({ type: "view", view: "room" }),
    wizardApi,
    setRoomState: (roomId, action) => act(() => api.setRoomState(roomId, action)),
    updateRoom: (roomId, patch) => act(() => api.updateRoom(roomId, patch)),
    setRoomFullAuto: (roomId, on, expected) => act(() => api.setRoomFullAuto(roomId, on, expected)),
    decideMessage: (roomId, seq, decision) => act(() => api.decideMessage(roomId, seq, decision)),
    continueMessage: (roomId, seq) => act(() => api.continueMessage(roomId, seq)),
    answerClose: (roomId, accept) => act(() => api.answerClose(roomId, accept)),
    addMember: (roomId, member) => act(() => api.addMember(roomId, member)),
    removeMember: (memberId) => act(() => api.removeMember(memberId)),
    setModerator: (roomId, moderator) => act(() => api.setModerator(roomId, moderator)),
    deleteWorktree: (memberId, force) => act(() => api.deleteWorktree(memberId, force)),
    saveRoomTemplate: async (roomId, name, replace) => {
      await act(async () => {
        const spec = await api.roomTemplate(roomId);
        await api.saveTemplate(name, spec, replace);
      });
      void readTemplates();
    },
    inspectRepo: (path) => call(() => api.inspectRepo(path)),
    listModels: (provider, refresh) => call(() => api.listModels(provider, refresh)),
    worktreeStatus: (memberId) => call(() => api.worktreeStatus(memberId)),

    async answerApproval(approvalId, answer) {
      try {
        await call(() => api.answerApproval(approvalId, answer));
      } catch (reason: unknown) {
        // The request can have closed, or it can be still open (the record
        // of an earlier answer failed, and the core waits before it tries
        // again). Read the list, so that the tray shows what the store
        // says, then give the error to the tray. The read never rejects.
        if (live !== null) {
          await readPart("approvals");
        }
        throw reason;
      }
    },
    listApprovalRules: (memberId) => call(() => api.listApprovalRules(memberId)),
    revokeApprovalRule: (ruleId) => act(() => api.revokeApprovalRule(ruleId)),
    compactMember: (memberId, keep) => act(() => api.compactMember(memberId, keep)),
    restartMember: (memberId) => act(() => api.restartMember(memberId)),
    stopTurn: (memberId) => act(() => api.stopTurn(memberId)),
    startFresh: (memberId) => act(() => api.startFresh(memberId)),
    editMember: (memberId, settings, expectedPreset) =>
      act(() => api.editMember(memberId, settings, expectedPreset)),
    getMemberSettings: (memberId) => call(() => api.getMemberSettings(memberId)),
    listSessions: (roomId, provider) => call(() => api.listSessions(roomId, provider)),
    describeSession: (provider, sessionId) => call(() => api.describeSession(provider, sessionId)),
    openSettings: () => dispatch({ type: "view", view: "settings" }),
    closeSettings: () => dispatch({ type: "view", view: "room" }),
    async saveAgentDefaults(defaults, expectedPreset) {
      const ticket = ++defaultsTicket;
      let saved: AgentDefaults;
      try {
        saved = await call(() => api.setAgentDefaults(defaults, expectedPreset));
      } catch (reason: unknown) {
        // Another screen changed the preset: the form gets the new values.
        if (reason instanceof CoreError && reason.kind === "conflict" && live !== null) {
          await readAgentDefaults();
        }
        throw reason;
      }
      if (ticket > defaultsApplied) {
        defaultsApplied = ticket;
        dispatch({ type: "agentDefaults", defaults: saved });
      }
    },
    chooseCliPath: (provider) =>
      providerChangeOnly(provider, "choose", () => act(() => api.chooseCliPath(provider))),
    clearCliPath: (provider) =>
      providerChangeOnly(provider, "clear", () => act(() => api.clearCliPath(provider))),
    dismissProviderResult: (provider) => dispatch({ type: "providerChangeDismiss", provider }),
    setApiKeyFallback: (provider, on) =>
      providerChangeOnly(provider, on ? "key-on" : "key-off", async () => {
        // The command carries only this provider and its new value: the
        // core reads the stored map and changes one entry under its lock of
        // the provider settings (issue #357). No value of another provider
        // goes from the UI to the core.
        //
        // The answer is the statuses after the release of the API-key route
        // and a refresh (docs/design-m4.md, section 6.3). It replaces the
        // statuses as a read of the providers does: a newer read or save
        // wins, and the held `providers://changed` events that are older
        // than it go.
        const ticket = ++providersTicket;
        try {
          await call(() =>
            gated(["providers"], async () => {
              const mark = gates.providers.mark();
              const statuses = await api.setApiKeyFallback(provider, on);
              if (ticket > providersApplied) {
                providersApplied = ticket;
                dispatch({ type: "providers", providers: statuses });
                gates.providers.drop(mark, () => true);
              }
            }),
          );
        } finally {
          // Also after an error: the core can write the setting and then
          // fail (the release of the key route did not end in time, section
          // 6.3). A failed read leaves its error in the state, and the group
          // blocks each key toggle until a read succeeds.
          await readSettingsPart("providerSettings");
        }
      }),
    async saveRoomDefaults(settings) {
      await call(() => api.setRoomDefaults(settings));
      await readSettingsPart("roomDefaults");
    },
    async saveNotificationSettings(settings) {
      await call(() => api.setNotificationSettings(settings));
      await readSettingsPart("notificationSettings");
    },
    sendTestNotification: () => act(() => api.sendTestNotification()),
    revealDataDir: (which) => act(() => api.revealDataDir(which)),
    async deleteDatabaseCopies() {
      try {
        await call(() => api.deleteDatabaseCopies());
      } finally {
        await readSettingsPart("dataInfo");
      }
    },
    exportRoom: (roomId, format) => call(() => api.exportRoom(roomId, format)),
    async deleteRoom(roomId) {
      deleting.add(roomId);
      try {
        await act(() => api.deleteRoom(roomId));
      } catch (reason: unknown) {
        deleting.delete(roomId);
        throw reason;
      }
    },
    dismissRoomDeleted: () => dispatch({ type: "dismissRoomDeleted" }),
    getRepoTrust: (path) => call(() => api.getRepoTrust(path)),
    setRepoTrust: (path, trusted) => call(() => api.setRepoTrust(path, trusted)),

    createRoom: async (spec, options) => {
      creating += 1;
      try {
        return await call(() =>
          gated(["rooms", "room"], async () => {
            const marks = roomMarks();
            const snapshot = await api.createRoom(spec);
            if (options?.show !== undefined && !options.show()) {
              // The page that sent the create went (phone issue 3.3): the
              // room goes in the list, and the view and the active room stay.
              listQuietly(snapshot.room, marks.rooms);
              return snapshot;
            }
            // The events of the new room that arrived during the call are held.
            // The gate gives them to the reducer after this snapshot.
            if (applySnapshot(snapshot, [], [], marks)) {
              loaded = null;
            }
            // The new room replaces the wizard.
            dispatch({ type: "view", view: "room" });
            return snapshot;
          }),
        );
      } finally {
        creating -= 1;
        if (creating === 0 && roomAfterCreate) {
          roomAfterCreate = false;
          if (live !== null && state.activeRoomId !== null) {
            void readPart("room");
          }
        }
      }
    },

    postMessage: (draft) =>
      call(() => {
        const roomId = state.activeRoomId;
        if (roomId === null) {
          return Promise.reject(new CoreError("invalid", "No room is open."));
        }
        return api.postMessage(roomId, draft);
      }),

    retryMember: (memberId) => call(() => api.retryMember(memberId)),

    refreshProviders: () => call(() => readProviders(true)),

    async reload() {
      const all: Promise<void>[] = [];
      if (state.readErrors.providers !== null) {
        all.push(readPart("providers"));
      }
      if (state.readErrors.rooms !== null) {
        all.push(readPart("rooms"));
      }
      const roomId = state.activeRoomId;
      // A failed room read with a room on the screen comes from a resync.
      if (roomId !== null && state.readErrors.room !== null) {
        all.push(readPart("room"));
      }
      if (roomId !== null && state.room !== null && state.readErrors.messages !== null) {
        all.push(readMissing(roomId));
      }
      if (state.readErrors.templates !== null) {
        all.push(readTemplates());
      }
      if (state.readErrors.approvals !== null) {
        all.push(readPart("approvals"));
      }
      if (state.readErrors.agentDefaults !== null) {
        all.push(readAgentDefaults());
      }
      // A failed read of the updater leaves `update` at `null`, and a build
      // with no `plugins.updater` sends no event (docs/design-updater.md, U7).
      if (state.update === null && state.core.state === "ready") {
        all.push(readUpdateStatus());
      }
      for (const read of SETTINGS_READS) {
        if (state.settingsErrors[read] !== null) {
          all.push(readSettingsPart(read));
        }
      }
      await Promise.all(all);
    },
  };
}
