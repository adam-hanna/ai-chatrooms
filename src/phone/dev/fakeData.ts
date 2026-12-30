// Invented data for the fake cores of the UI (docs/design-phone.md, section
// 21.2). The tests of the UI (`src/state/fakeCore.ts`) and the phone build in
// a browser (`src/phone/dev/transport.ts`, `pnpm dev:phone`) use it. The
// desktop build does not import this file: it fails when a module of
// `src/phone/` is in its output (`vite.config.ts`).
//
// Each name, path and text here is invented. The provider IDs are not real
// providers.

import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { AppInfo } from "../../bindings/AppInfo";
import type { DataInfo } from "../../bindings/DataInfo";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageView } from "../../bindings/MessageView";
import type { NotificationSettings } from "../../bindings/NotificationSettings";
import type { ProviderSettings } from "../../bindings/ProviderSettings";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RoomSnapshot } from "../../bindings/RoomSnapshot";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import { DEFAULT_ROOM_SETTINGS } from "../../features/roomSettings/limits";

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
  system: "macos",
};

// The recorded room of the phone build in a browser.

/** One invented provider. Its texts come from here, as the catalog gives them in the app. */
function sampleProvider(id: string, displayName: string): ProviderStatus {
  return {
    id,
    displayName,
    install: { state: "installed", path: `/opt/sample/bin/${id}`, version: "1.0.0" },
    missingFlags: [],
    credential: "subscription",
    loginCommand: `${id} login`,
    probeFailed: false,
    usable: true,
    capabilities: {
      compact: true,
      compactKeep: true,
      setModelLive: false,
      contextUsage: true,
      permissionRequests: true,
      listSessions: false,
      interrupt: true,
      steer: true,
    },
    source: null,
    versionTested: true,
    route: "subscription",
    apiKeyFallback: false,
    texts: { presetHelp: {}, settingsNote: null, adoptNote: null, approvalNote: null },
    catalogNote: null,
    moderatorDefault: null,
  };
}

export const SAMPLE_PROVIDERS: ProviderStatus[] = [
  sampleProvider("alpha", "Alpha CLI"),
  sampleProvider("beta", "Beta CLI"),
];

export const SAMPLE_ROOM_ID = "sample-room";

export const SAMPLE_ROOM: RoomSummary = {
  fullAuto: false,
  fullAutoEnding: false,
  id: SAMPLE_ROOM_ID,
  name: "Parser fixes",
  brief: "Fix the date parser and add tests for each format.",
  repoPath: "/work/sample-repo",
  state: "running",
  lastSeq: 5,
  createdAt: 1767000000,
  baseBranch: "main",
  settings: DEFAULT_ROOM_SETTINGS,
  pauseReason: null,
  quiet: false,
  needsRouting: 0,
  readSeq: 5,
  closeProposal: null,
  hasModerator: true,
  needsApproval: 0,
  waiting: 0,
  moderatorTurns: 2,
  turnsUsed: 4,
};

function sampleMember(id: string, change: Partial<MemberView>): MemberView {
  return {
    id,
    roomId: SAMPLE_ROOM_ID,
    name: id,
    kind: "agent",
    role: "",
    about: "",
    provider: "alpha",
    model: null,
    effort: null,
    permissionPreset: "edit_worktree",
    state: "idle",
    error: null,
    route: "subscription",
    pendingDeliveries: 0,
    removed: false,
    isModerator: false,
    hold: null,
    cwd: "/work/sample-repo",
    worktreePath: null,
    branch: null,
    joinedSeq: 0,
    contextPolicy: "compact",
    compactThreshold: 75,
    context: null,
    queued: null,
    adopted: false,
    promptBytes: 0,
    processPreset: null,
    ...change,
  };
}

export const SAMPLE_MEMBERS: MemberView[] = [
  sampleMember("human", {
    kind: "human",
    provider: null,
    permissionPreset: null,
    route: null,
    cwd: null,
  }),
  sampleMember("moderator", {
    role: "moderator",
    about: "Checks each message between the agents.",
    provider: "beta",
    permissionPreset: "ask",
    isModerator: true,
    cwd: null,
  }),
  sampleMember("builder", {
    role: "implementer",
    about: "Writes the code.",
    state: "running",
    worktreePath: "/work/sample-repo/.aichatrooms/worktrees/builder",
    branch: "aichatrooms/builder",
  }),
  sampleMember("checker", {
    role: "reviewer",
    about: "Reads each change and runs the tests.",
    provider: "beta",
    worktreePath: "/work/sample-repo/.aichatrooms/worktrees/checker",
    branch: "aichatrooms/checker",
  }),
];

export const SAMPLE_SNAPSHOT: RoomSnapshot = { room: SAMPLE_ROOM, members: SAMPLE_MEMBERS };

function sampleMessage(seq: number, change: Partial<MessageView>): MessageView {
  return {
    roomId: SAMPLE_ROOM_ID,
    seq,
    from: "human",
    to: [],
    kind: "message",
    body: "",
    replyTo: null,
    depth: 0,
    urgent: false,
    routingState: "addressed",
    failedFor: [],
    createdAt: 1767000000 + seq * 60,
    decision: null,
    ...change,
  };
}

export const SAMPLE_MESSAGES: MessageView[] = [
  sampleMessage(1, {
    to: ["builder"],
    kind: "task",
    body: "The parser refuses dates like `2026-12-30T08:00`. Fix it, and add a test for each format in the README.",
  }),
  sampleMessage(2, {
    from: "builder",
    to: ["human"],
    kind: "fyi",
    body: "I found the cause: the pattern needs seconds. I make them optional now.",
    replyTo: 1,
    depth: 1,
  }),
  sampleMessage(3, {
    from: "builder",
    to: ["checker"],
    kind: "result",
    body: [
      "The fix is ready on my branch. Changed files:",
      "",
      "- `src/date.ts`: seconds are optional",
      "- `tests/date.test.ts`: one test for each format",
      "",
      "```ts",
      "const PATTERN = /^(\\d{4})-(\\d{2})-(\\d{2})T(\\d{2}):(\\d{2})(?::(\\d{2}))?$/;",
      "```",
    ].join("\n"),
    replyTo: 1,
    depth: 1,
    routingState: "routed",
  }),
  sampleMessage(4, {
    from: "checker",
    to: ["builder"],
    kind: "question",
    body: "Do you also accept a time zone at the end, for example `Z`?",
    replyTo: 3,
    depth: 2,
    routingState: "routed",
  }),
  sampleMessage(5, {
    from: "builder",
    to: ["checker", "human"],
    kind: "message",
    body: "Not yet. I add it now, with two more tests.",
    replyTo: 4,
    depth: 3,
    routingState: "routed",
  }),
];
