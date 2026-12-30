// A fake core for the tests of the hook and the components. Each command
// returns a promise that the test resolves or rejects when it wants. The app
// does not import this file.
//
// The commands of `AUTO_ANSWERS` answer at once with a default value, so that
// the M1 tests need no change for the M2 reads (`read_room_events`,
// `mark_room_read`, `list_templates`). A test that controls one of them calls
// `manual(name)` first. The M3 reads of the start (`list_approvals`,
// `get_agent_defaults`) also answer at once, and so do the M4 reads of the
// settings page (`get_provider_settings`, `get_room_defaults`,
// `get_notification_settings`, `get_data_info`).

import type { AgentDefaults } from "../bindings/AgentDefaults";
import type { AgentSettings } from "../bindings/AgentSettings";
import type { AppInfo } from "../bindings/AppInfo";
import type { ApprovalAnswer } from "../bindings/ApprovalAnswer";
import type { ApprovalRuleView } from "../bindings/ApprovalRuleView";
import type { ApprovalView } from "../bindings/ApprovalView";
import type { DataInfo } from "../bindings/DataInfo";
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
import type { TemplateSummary } from "../bindings/TemplateSummary";
import type { UpdateStatus } from "../bindings/UpdateStatus";
import type { WorktreeStatus } from "../bindings/WorktreeStatus";
import type { CoreEvent } from "../core/events";
import { DEFAULT_ROOM_SETTINGS } from "../features/roomSettings/limits";
import type { CoreApi } from "./controller";
import { type Deferred, deferred } from "./testing";

export const INFO: AppInfo = { name: "Test App", version: "1.2.3", schemaVersion: 2 };

/** The defaults for new agents that `get_agent_defaults` gives until a test calls `manual`. */
export const AGENT_DEFAULTS: AgentDefaults = {
  permissionPreset: "edit_worktree",
  workerPolicy: "compact",
  moderatorPolicy: "restart",
  compactThreshold: 75,
  worktree: true,
  roles: {},
};

/** The M4 settings values that the getters give until a test calls `manual`. */
export const PROVIDER_SETTINGS: ProviderSettings = { apiKeyFallback: {} };
export const NOTIFICATION_SETTINGS: NotificationSettings = {
  approval: true,
  agentError: true,
  guardrail: true,
  quiet: false,
  apiKeyRoute: true,
};
export const DATA_INFO: DataInfo = {
  databasePath: "/data/aichatrooms.sqlite",
  logDir: "/data/logs",
  databaseBytes: 4096,
  copies: [],
  copiesError: null,
};
/** The updater of a build with no public key (docs/design-updater.md, section 3). */
export const UPDATE_STATUS: UpdateStatus = {
  currentVersion: "1.2.3",
  configured: false,
  autoCheck: true,
  lastCheck: null,
  offer: null,
  phase: { kind: "idle" },
  error: null,
  lastInstall: null,
};

type Calls = {
  appInfo: [];
  listProviders: [refresh: boolean];
  listRooms: [];
  createRoom: [spec: NewRoom];
  getRoom: [roomId: string];
  readMessages: [roomId: string, afterSeq: number | null, limit: number | null];
  postMessage: [roomId: string, draft: MessageDraft];
  retryMember: [memberId: string];
  readRoomEvents: [
    roomId: string,
    afterId: number | null,
    beforeId: number | null,
    limit: number | null,
  ];
  markRoomRead: [roomId: string, seq: number];
  setRoomState: [roomId: string, action: RoomAction];
  updateRoom: [roomId: string, patch: RoomPatch];
  setRoomFullAuto: [roomId: string, on: boolean, expected: boolean];
  addMember: [roomId: string, member: NewMember];
  removeMember: [memberId: string];
  setModerator: [roomId: string, moderator: NewModerator];
  decideMessage: [roomId: string, seq: number, decision: DecisionDraft];
  continueMessage: [roomId: string, seq: number];
  answerClose: [roomId: string, accept: boolean];
  listTemplates: [];
  getTemplate: [id: string];
  saveTemplate: [name: string, spec: NewRoom, replace: boolean];
  deleteTemplate: [id: string];
  roomTemplate: [roomId: string];
  inspectRepo: [path: string];
  getRepoTrust: [path: string];
  setRepoTrust: [path: string, trusted: boolean];
  worktreeStatus: [memberId: string];
  deleteWorktree: [memberId: string, force: boolean];
  listModels: [provider: string, refresh: boolean];
  listApprovals: [];
  answerApproval: [approvalId: string, answer: ApprovalAnswer];
  listApprovalRules: [memberId: string];
  revokeApprovalRule: [ruleId: string];
  compactMember: [memberId: string, keep: string | null];
  restartMember: [memberId: string];
  stopTurn: [memberId: string];
  startFresh: [memberId: string];
  editMember: [memberId: string, settings: AgentSettings];
  getMemberSettings: [memberId: string];
  listSessions: [roomId: string, provider: string];
  describeSession: [provider: string, sessionId: string];
  getAgentDefaults: [];
  setAgentDefaults: [defaults: AgentDefaults];
  chooseCliPath: [provider: string];
  clearCliPath: [provider: string];
  getProviderSettings: [];
  setApiKeyFallback: [provider: string, on: boolean];
  getRoomDefaults: [];
  setRoomDefaults: [settings: RoomSettings];
  getNotificationSettings: [];
  setNotificationSettings: [settings: NotificationSettings];
  sendTestNotification: [];
  getDataInfo: [];
  revealDataDir: [which: "database" | "logs"];
  exportRoom: [roomId: string, format: ExportFormat];
  deleteRoom: [roomId: string];
  getUpdateStatus: [];
  deleteDatabaseCopies: [];
};

type Results = {
  appInfo: AppInfo;
  listProviders: ProviderStatus[];
  listRooms: RoomSummary[];
  createRoom: RoomSnapshot;
  getRoom: RoomSnapshot;
  readMessages: MessageView[];
  postMessage: PostReceipt;
  retryMember: undefined;
  readRoomEvents: RoomEventView[];
  markRoomRead: undefined;
  setRoomState: RoomSummary;
  updateRoom: RoomSummary;
  setRoomFullAuto: RoomSummary;
  addMember: MemberView;
  removeMember: undefined;
  setModerator: MemberView;
  decideMessage: PostReceipt;
  continueMessage: PostReceipt;
  answerClose: RoomSummary;
  listTemplates: TemplateSummary[];
  getTemplate: RoomTemplate;
  saveTemplate: TemplateSummary;
  deleteTemplate: undefined;
  roomTemplate: NewRoom;
  inspectRepo: RepoInfo;
  getRepoTrust: RepoTrustInfo;
  setRepoTrust: RepoTrustInfo;
  worktreeStatus: WorktreeStatus;
  deleteWorktree: undefined;
  listModels: ModelOptions;
  listApprovals: ApprovalView[];
  answerApproval: undefined;
  listApprovalRules: ApprovalRuleView[];
  revokeApprovalRule: undefined;
  compactMember: undefined;
  restartMember: undefined;
  stopTurn: undefined;
  startFresh: undefined;
  editMember: MemberView;
  getMemberSettings: AgentSettings;
  listSessions: SessionOption[];
  describeSession: SessionOption;
  getAgentDefaults: AgentDefaults;
  setAgentDefaults: AgentDefaults;
  chooseCliPath: string | null;
  clearCliPath: undefined;
  getProviderSettings: ProviderSettings;
  setApiKeyFallback: ProviderStatus[];
  getRoomDefaults: RoomSettings;
  setRoomDefaults: undefined;
  getNotificationSettings: NotificationSettings;
  setNotificationSettings: undefined;
  sendTestNotification: undefined;
  getDataInfo: DataInfo;
  revealDataDir: undefined;
  exportRoom: ExportReceipt | null;
  deleteRoom: undefined;
  getUpdateStatus: UpdateStatus;
  deleteDatabaseCopies: undefined;
};

export type CommandName = keyof Calls;

/** The commands that answer at once, with these values, until a test calls `manual`. */
const AUTO_ANSWERS: { [Name in CommandName]?: () => Results[Name] } = {
  readRoomEvents: () => [],
  markRoomRead: () => undefined,
  listTemplates: () => [],
  listApprovals: () => [],
  getAgentDefaults: () => AGENT_DEFAULTS,
  // M4: the settings page reads them when it opens.
  getProviderSettings: () => PROVIDER_SETTINGS,
  getRoomDefaults: () => DEFAULT_ROOM_SETTINGS,
  getNotificationSettings: () => NOTIFICATION_SETTINGS,
  getDataInfo: () => DATA_INFO,
  // The updater: the controller reads it after the start of the core.
  getUpdateStatus: () => UPDATE_STATUS,
};

type Pending<Name extends CommandName> = { args: Calls[Name]; reply: Deferred<Results[Name]> };

export class FakeCore {
  /** Each step in order: `listen`, `listening` (the listeners exist), then each command name. */
  readonly log: string[] = [];
  /** One entry for each `onCoreEvent` call. */
  private listeners: {
    handler: (event: CoreEvent) => void;
    listening: Deferred<() => void>;
    state: "waiting" | "active" | "stopped" | "failed";
  }[] = [];
  private pending: { [Name in CommandName]: Pending<Name>[] } = {
    appInfo: [],
    listProviders: [],
    listRooms: [],
    createRoom: [],
    getRoom: [],
    readMessages: [],
    postMessage: [],
    retryMember: [],
    readRoomEvents: [],
    markRoomRead: [],
    setRoomState: [],
    updateRoom: [],
    setRoomFullAuto: [],
    addMember: [],
    removeMember: [],
    setModerator: [],
    decideMessage: [],
    continueMessage: [],
    answerClose: [],
    listTemplates: [],
    getTemplate: [],
    saveTemplate: [],
    deleteTemplate: [],
    roomTemplate: [],
    inspectRepo: [],
    getRepoTrust: [],
    setRepoTrust: [],
    worktreeStatus: [],
    deleteWorktree: [],
    listModels: [],
    listApprovals: [],
    answerApproval: [],
    listApprovalRules: [],
    revokeApprovalRule: [],
    compactMember: [],
    restartMember: [],
    stopTurn: [],
    startFresh: [],
    editMember: [],
    getMemberSettings: [],
    listSessions: [],
    describeSession: [],
    getAgentDefaults: [],
    setAgentDefaults: [],
    chooseCliPath: [],
    clearCliPath: [],
    getProviderSettings: [],
    setApiKeyFallback: [],
    getRoomDefaults: [],
    setRoomDefaults: [],
    getNotificationSettings: [],
    setNotificationSettings: [],
    sendTestNotification: [],
    getDataInfo: [],
    revealDataDir: [],
    exportRoom: [],
    deleteRoom: [],
    getUpdateStatus: [],
    deleteDatabaseCopies: [],
  };
  /** The commands that answer at once. */
  private readonly auto = new Set<CommandName>(Object.keys(AUTO_ANSWERS) as CommandName[]);
  /** The arguments of each call of a command that answered at once, oldest first. */
  readonly answered: { [Name in CommandName]?: Calls[Name][] } = {};
  readonly api: CoreApi = {
    onCoreEvent: (handler) => {
      this.log.push("listen");
      const listening = deferred<() => void>();
      this.listeners.push({ handler, listening, state: "waiting" });
      return listening.promise;
    },
    appInfo: () => this.call("appInfo"),
    listProviders: (refresh) => this.call("listProviders", refresh),
    listRooms: () => this.call("listRooms"),
    createRoom: (spec) => this.call("createRoom", spec),
    getRoom: (roomId) => this.call("getRoom", roomId),
    readMessages: (roomId, afterSeq, limit) => this.call("readMessages", roomId, afterSeq, limit),
    postMessage: (roomId, draft) => this.call("postMessage", roomId, draft),
    retryMember: (memberId) => this.call("retryMember", memberId),
    readRoomEvents: (roomId, afterId, beforeId, limit) =>
      this.call("readRoomEvents", roomId, afterId, beforeId, limit),
    markRoomRead: (roomId, seq) => this.call("markRoomRead", roomId, seq),
    setRoomState: (roomId, action) => this.call("setRoomState", roomId, action),
    updateRoom: (roomId, patch) => this.call("updateRoom", roomId, patch),
    setRoomFullAuto: (roomId, on, expected) => this.call("setRoomFullAuto", roomId, on, expected),
    addMember: (roomId, member) => this.call("addMember", roomId, member),
    removeMember: (memberId) => this.call("removeMember", memberId),
    setModerator: (roomId, moderator) => this.call("setModerator", roomId, moderator),
    decideMessage: (roomId, seq, decision) => this.call("decideMessage", roomId, seq, decision),
    continueMessage: (roomId, seq) => this.call("continueMessage", roomId, seq),
    answerClose: (roomId, accept) => this.call("answerClose", roomId, accept),
    listTemplates: () => this.call("listTemplates"),
    getTemplate: (id) => this.call("getTemplate", id),
    saveTemplate: (name, spec, replace) => this.call("saveTemplate", name, spec, replace),
    deleteTemplate: (id) => this.call("deleteTemplate", id),
    roomTemplate: (roomId) => this.call("roomTemplate", roomId),
    inspectRepo: (path) => this.call("inspectRepo", path),
    getRepoTrust: (path) => this.call("getRepoTrust", path),
    setRepoTrust: (path, trusted) => this.call("setRepoTrust", path, trusted),
    worktreeStatus: (memberId) => this.call("worktreeStatus", memberId),
    deleteWorktree: (memberId, force) => this.call("deleteWorktree", memberId, force),
    listModels: (provider, refresh) => this.call("listModels", provider, refresh),
    listApprovals: () => this.call("listApprovals"),
    answerApproval: (approvalId, answer) => this.call("answerApproval", approvalId, answer),
    listApprovalRules: (memberId) => this.call("listApprovalRules", memberId),
    revokeApprovalRule: (ruleId) => this.call("revokeApprovalRule", ruleId),
    compactMember: (memberId, keep) => this.call("compactMember", memberId, keep),
    restartMember: (memberId) => this.call("restartMember", memberId),
    stopTurn: (memberId) => this.call("stopTurn", memberId),
    startFresh: (memberId) => this.call("startFresh", memberId),
    editMember: (memberId, settings) => this.call("editMember", memberId, settings),
    getMemberSettings: (memberId) => this.call("getMemberSettings", memberId),
    listSessions: (roomId, provider) => this.call("listSessions", roomId, provider),
    describeSession: (provider, sessionId) => this.call("describeSession", provider, sessionId),
    getAgentDefaults: () => this.call("getAgentDefaults"),
    setAgentDefaults: (defaults) => this.call("setAgentDefaults", defaults),
    chooseCliPath: (provider) => this.call("chooseCliPath", provider),
    clearCliPath: (provider) => this.call("clearCliPath", provider),
    getProviderSettings: () => this.call("getProviderSettings"),
    setApiKeyFallback: (provider, on) => this.call("setApiKeyFallback", provider, on),
    getRoomDefaults: () => this.call("getRoomDefaults"),
    setRoomDefaults: (settings) => this.call("setRoomDefaults", settings),
    getNotificationSettings: () => this.call("getNotificationSettings"),
    setNotificationSettings: (settings) => this.call("setNotificationSettings", settings),
    sendTestNotification: () => this.call("sendTestNotification"),
    getDataInfo: () => this.call("getDataInfo"),
    revealDataDir: (which) => this.call("revealDataDir", which),
    exportRoom: (roomId, format) => this.call("exportRoom", roomId, format),
    deleteRoom: (roomId) => this.call("deleteRoom", roomId),
    getUpdateStatus: () => this.call("getUpdateStatus"),
    deleteDatabaseCopies: () => this.call("deleteDatabaseCopies"),
  };

  /** The command waits for the test from now on, as each other command does. */
  manual(name: CommandName): void {
    this.auto.delete(name);
  }

  private call<Name extends CommandName>(name: Name, ...args: Calls[Name]): Promise<Results[Name]> {
    this.log.push(name);
    const answer = AUTO_ANSWERS[name] as (() => Results[Name]) | undefined;
    if (this.auto.has(name) && answer !== undefined) {
      const list = (this.answered[name] ?? []) as Calls[Name][];
      list.push(args);
      (this.answered as Record<string, unknown>)[name] = list;
      return Promise.resolve(answer());
    }
    const reply = deferred<Results[Name]>();
    this.pending[name].push({ args, reply });
    return reply.promise;
  }

  /** The listeners of each waiting `onCoreEvent` call now exist. */
  listen(): void {
    this.log.push("listening");
    for (const listener of this.listeners) {
      if (listener.state === "waiting") {
        listener.state = "active";
        listener.listening.resolve(() => {
          listener.state = "stopped";
        });
      }
    }
  }

  /** The listeners of each waiting `onCoreEvent` call could not be made. */
  failListen(reason: unknown): void {
    for (const listener of this.listeners) {
      if (listener.state === "waiting") {
        listener.state = "failed";
        listener.listening.reject(reason);
      }
    }
  }

  /** The count of `onCoreEvent` calls whose listeners were stopped. */
  get unlistened(): number {
    return this.listeners.filter((listener) => listener.state === "stopped").length;
  }

  /** The count of `onCoreEvent` calls whose listeners exist now. */
  get activeListeners(): number {
    return this.listeners.filter((listener) => listener.state === "active").length;
  }

  /** The core sends an event. Only the listeners that exist get it. */
  emit(event: CoreEvent): void {
    for (const listener of this.listeners) {
      if (listener.state === "active") {
        listener.handler(event);
      }
    }
  }

  /** The calls of a command that wait for an answer, oldest first. */
  calls<Name extends CommandName>(name: Name): Calls[Name][] {
    return this.pending[name].map((item) => item.args);
  }

  /** Answers the oldest waiting call of a command. */
  resolve<Name extends CommandName>(name: Name, value: Results[Name]): void {
    this.take(name).reply.resolve(value);
  }

  /**
   * Answers the waiting call of a command at `index` (0 is the oldest). The
   * real `invoke` can answer calls out of order.
   */
  resolveAt<Name extends CommandName>(name: Name, index: number, value: Results[Name]): void {
    this.takeAt(name, index).reply.resolve(value);
  }

  /** Rejects the waiting call of a command at `index` (0 is the oldest). */
  rejectAt(name: CommandName, index: number, reason: unknown): void {
    this.takeAt(name, index).reply.reject(reason);
  }

  private takeAt<Name extends CommandName>(name: Name, index: number): Pending<Name> {
    const [item] = this.pending[name].splice(index, 1);
    if (item === undefined) {
      throw new Error(`no call ${index} of ${name} waits for an answer`);
    }
    return item;
  }

  /** Rejects the oldest waiting call of a command. */
  reject(name: CommandName, reason: unknown): void {
    this.take(name).reply.reject(reason);
  }

  private take<Name extends CommandName>(name: Name): Pending<Name> {
    const item = this.pending[name].shift();
    if (item === undefined) {
      throw new Error(`no call of ${name} waits for an answer`);
    }
    return item;
  }
}
