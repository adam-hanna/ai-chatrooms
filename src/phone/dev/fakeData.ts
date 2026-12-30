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
import type { ApprovalView } from "../../bindings/ApprovalView";
import type { DataInfo } from "../../bindings/DataInfo";
import type { FolderPage } from "../../bindings/FolderPage";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageView } from "../../bindings/MessageView";
import type { NotificationSettings } from "../../bindings/NotificationSettings";
import type { ProviderSettings } from "../../bindings/ProviderSettings";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoomSnapshot } from "../../bindings/RoomSnapshot";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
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

// Phone issue 3.2: more invented data for the screens of the narrow layout
// (docs/design-phone.md, section 14.2): a second room with the room switch
// "Full auto for every agent" on, an open approval with the choices of the
// core, and two turns of an agent with a long tool result.

export const SECOND_ROOM_ID = "second-room";

/** A second room: on Full auto, with an agent that waits for an approval. */
export const SECOND_ROOM: RoomSummary = {
  ...SAMPLE_ROOM,
  id: SECOND_ROOM_ID,
  name: "Release notes for the next version of the sample tool",
  brief: "Write the release notes from the merged changes.",
  repoPath: "/work/sample-docs",
  fullAuto: true,
  lastSeq: 9,
  readSeq: 6,
  createdAt: 1767000600,
  needsApproval: 1,
  moderatorTurns: 0,
  turnsUsed: 1,
};

/** The open requests: one of `builder` in the recorded room. */
export const SAMPLE_APPROVALS: ApprovalView[] = [
  {
    id: "approval-1",
    roomId: SAMPLE_ROOM_ID,
    memberId: "builder",
    memberName: "builder",
    roomName: SAMPLE_ROOM.name,
    tool: "Bash",
    input: JSON.stringify({ command: 'git commit -m "Make the seconds optional"' }),
    cwd: "/work/sample-repo/.aichatrooms/worktrees/builder",
    note: "Allow once allows the whole line of this request.",
    state: "open",
    reason: null,
    remember: false,
    createdAt: 1767000400,
    answeredAt: null,
    choices: [
      { id: "first-words", kind: "prefix", starts: [["git", "commit"]], proposal: true },
      { id: "first-word", kind: "prefix", starts: [["git"]], proposal: false },
      { id: "exact", kind: "exact", starts: [], proposal: false },
    ],
    unsandboxed: false,
  },
];

/** A long output of a test run: about 40 KB, so that a page has only its start. */
const LONG_OUTPUT = Array.from(
  { length: 900 },
  (_, index) => `ok ${index + 1} - parses the date format number ${index + 1}`,
).join("\n");

/** The preview of the long output: its first `bytes`, and the mark of the core. */
export function previewOf(bytes: number): { summary: string; cutBytes: number } {
  const shown = LONG_OUTPUT.slice(0, bytes);
  const cutBytes = LONG_OUTPUT.length - shown.length;
  return { summary: `${shown}\n[${cutBytes} more bytes]`, cutBytes };
}

/** The whole long output, as `read_turn_row` gives it. */
export const LONG_RESULT = { id: "call-2", ok: true, summary: LONG_OUTPUT };

/** Two turns of `builder`. The second one has a long tool result. */
export function sampleTurns(previewBytes: number): TranscriptTurn[] {
  const preview = previewOf(previewBytes);
  return [
    {
      id: "turn-1",
      trigger: "delivery",
      state: "completed",
      input: "The parser refuses dates like 2026-12-30T08:00.",
      contextTokens: 12000,
      inputTokens: 900,
      outputTokens: 300,
      startedAt: 1767000100000,
      endedAt: 1767000160000,
      sessionStart: true,
      events: [
        {
          idx: 0,
          kind: "thinking",
          payload: JSON.stringify({ text: "**The pattern** needs seconds today." }),
        },
        {
          idx: 1,
          kind: "tool_call",
          payload: JSON.stringify({
            id: "call-1",
            name: "Read",
            input: { file_path: "src/date.ts" },
          }),
        },
        {
          idx: 2,
          kind: "tool_result",
          payload: JSON.stringify({
            id: "call-1",
            ok: true,
            summary: "const PATTERN = /^(\\d{4})-(\\d{2})-(\\d{2})T(\\d{2}):(\\d{2}):(\\d{2})$/;",
          }),
        },
        {
          idx: 3,
          kind: "text",
          payload: JSON.stringify({
            text: "I found the cause: the pattern needs seconds. I make them optional now.",
          }),
        },
      ],
    },
    {
      id: "turn-2",
      trigger: "delivery",
      state: "completed",
      input: "Run the tests.",
      contextTokens: 15000,
      inputTokens: 400,
      outputTokens: 200,
      startedAt: 1767000300000,
      endedAt: 1767000360000,
      sessionStart: false,
      events: [
        {
          idx: 0,
          kind: "tool_call",
          payload: JSON.stringify({ id: "call-2", name: "Bash", input: { command: "npm test" } }),
        },
        {
          idx: 1,
          kind: "tool_result",
          payload: JSON.stringify({ id: "call-2", ok: true, summary: preview.summary }),
          cutBytes: preview.cutBytes,
        },
        {
          idx: 2,
          kind: "text",
          payload: JSON.stringify({ text: "Each test passes. The fix is ready on my branch." }),
        },
      ],
    },
  ];
}

/**
 * Phone issue 3.3: an invented folder tree for the folder browser of the
 * wizard. The roots are the home folder and the folders of the two rooms.
 */
const FOLDERS: Record<string, string[]> = {
  "/home/demo": ["archive", "notes", "projects"],
  "/home/demo/projects": ["parser", "website", "a-folder-with-a-very-long-name-for-the-layout"],
  "/home/demo/projects/parser": ["docs", "src", "tests"],
  "/work/sample-repo": ["docs", "src"],
  "/work/sample-docs": [],
};

const GIT_FOLDERS = new Set([
  "/home/demo/projects/parser",
  "/home/demo/projects/website",
  "/work/sample-repo",
  "/work/sample-docs",
]);

const FOLDER_ROOTS = ["/home/demo", "/work/sample-repo", "/work/sample-docs"];

/** The page of `list_folders` for `path` (`null`: the roots). */
export function sampleFolders(path: string | null): FolderPage {
  const item = (name: string, full: string) => ({
    name,
    path: full,
    isGitRepo: GIT_FOLDERS.has(full),
  });
  if (path === null) {
    return {
      path: null,
      parent: null,
      folders: FOLDER_ROOTS.map((root) =>
        item(root === "/home/demo" ? "Home" : (root.split("/").pop() ?? root), root),
      ),
      more: false,
    };
  }
  const inRoot = FOLDER_ROOTS.find((root) => path === root || path.startsWith(`${root}/`));
  if (inRoot === undefined) {
    throw {
      kind: "invalid",
      message:
        "the folder is not inside your home folder or the folder of a room; choose another folder",
    };
  }
  const parent = path === inRoot ? null : path.slice(0, path.lastIndexOf("/"));
  // The page of the home folder looks into none of its folders (design-phone 15).
  const home = path === "/home/demo";
  return {
    path,
    parent,
    folders: (FOLDERS[path] ?? []).map((name) => {
      const folder = item(name, `${path}/${name}`);
      return home ? { ...folder, isGitRepo: false } : folder;
    }),
    more: false,
    isGitRepo: GIT_FOLDERS.has(path),
  };
}

/** The answer of `inspect_repo` for an invented folder. */
export function sampleRepo(path: string): RepoInfo {
  const git = GIT_FOLDERS.has(path);
  return {
    path,
    isGit: git,
    missing: false,
    toplevel: git ? path : null,
    branch: git ? "main" : null,
    branches: git ? ["main", "next"] : [],
    dirty: false,
    error: null,
  };
}
