// The fake core of the phone build in a browser (docs/design-phone.md,
// section 21.2). `pnpm dev:phone` takes this module in place of
// `src/core/transport.ts`, so the phone form runs with no Tauri, no phone Rust
// and no computer. It answers the reads with the invented data of
// `fakeData.ts`, and keeps the messages that you post until the page loads
// again. Each other change fails with a clear text.
//
// Phone issue 4.1: the commands of the phone itself (`phone_state`, the lock,
// pairing, "This phone") go to the fake phone Rust of `fakePhone.ts`. The
// query `?phone=<scene>` chooses its first state.

import type { MessageDraft } from "../../bindings/MessageDraft";
import type { MessageView } from "../../bindings/MessageView";
import type { PostReceipt } from "../../bindings/PostReceipt";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { COMMANDS } from "../../core/commands";
import type { InvokeArgs, Transport, UnlistenFn } from "../../core/transport";
import { watchLocked } from "../core/lockedAnswer";
import { isPhoneCommand } from "../core/phoneCommands";
import {
  AGENT_DEFAULTS,
  DATA_INFO,
  INFO,
  LONG_RESULT,
  NOTIFICATION_SETTINGS,
  PROVIDER_SETTINGS,
  SAMPLE_APPROVALS,
  SAMPLE_MEMBERS,
  SAMPLE_MESSAGES,
  SAMPLE_PROVIDERS,
  SAMPLE_ROOM,
  SECOND_ROOM,
  SECOND_ROOM_ID,
  sampleFolders,
  sampleRepo,
  sampleTurns,
  UPDATE_STATUS,
} from "./fakeData";
import { createFakePhone } from "./fakePhone";

export type { InvokeArgs, Transport, UnlistenFn } from "../../core/transport";

type CommandName = (typeof COMMANDS)[keyof typeof COMMANDS];

/** The messages of the recorded room, and each message that you post. */
const messages: MessageView[] = [...SAMPLE_MESSAGES];
/** The recorded room. A post changes its last `seq`. */
let room: RoomSummary = { ...SAMPLE_ROOM };

/** The listeners of each event. */
const listeners = new Map<string, Set<(payload: unknown) => void>>();

function emit(event: string, payload: unknown): void {
  for (const handler of listeners.get(event) ?? []) {
    handler(payload);
  }
}

/** The fake phone Rust, in the state of the query `?phone=<scene>`. */
const phone = createFakePhone(
  typeof window === "undefined"
    ? ""
    : (new URLSearchParams(window.location.search).get("phone") ?? ""),
  emit,
);

function post(args: InvokeArgs): PostReceipt {
  const draft = args.draft as MessageDraft;
  const last = messages.at(-1)?.seq ?? 0;
  const message: MessageView = {
    roomId: room.id,
    seq: last + 1,
    from: "human",
    to: draft.to,
    kind: draft.kind ?? "message",
    body: draft.body,
    replyTo: draft.replyTo,
    depth: 0,
    urgent: draft.urgent,
    routingState: "addressed",
    failedFor: [],
    createdAt: Math.floor(Date.now() / 1000),
    decision: null,
  };
  messages.push(message);
  room = { ...room, lastSeq: message.seq, readSeq: message.seq };
  const changed = room;
  // The core sends the events after the commit, so the answer comes first.
  queueMicrotask(() => {
    emit("message://appended", message);
    emit("room://changed", changed);
  });
  return { seq: message.seq, deliveredTo: [], toHuman: false, waiting: null, noticeSeq: null };
}

/** The answer of each command that the fake core knows. */
const ANSWERS: { [Name in CommandName]?: (args: InvokeArgs) => unknown } = {
  app_info: () => INFO,
  get_agent: (args) => ({
    member: SAMPLE_MEMBERS.find((member) => member.id === args.memberId) ?? SAMPLE_MEMBERS[1],
    roomId: room.id,
    roomName: room.name,
    roomState: room.state,
  }),
  get_agent_defaults: () => AGENT_DEFAULTS,
  get_data_info: () => DATA_INFO,
  get_member_settings: () => ({
    role: "implementer",
    about: "Writes the code of the parser.",
    prompt: "Fix the date parser. Add a test for each format.",
    model: null,
    effort: null,
    permissionPreset: "edit_worktree",
    contextPolicy: "compact",
    compactThreshold: 75,
  }),
  get_notification_settings: () => NOTIFICATION_SETTINGS,
  get_provider_settings: () => PROVIDER_SETTINGS,
  get_repo_trust: (args) => ({
    path: args.path,
    root: args.path,
    trusted: false,
    settings: [],
    instructions: [],
  }),
  get_room: (args) =>
    args.roomId === SECOND_ROOM_ID
      ? {
          room: SECOND_ROOM,
          members: SAMPLE_MEMBERS.map((member) => ({ ...member, roomId: SECOND_ROOM_ID })),
        }
      : { room, members: SAMPLE_MEMBERS },
  get_room_defaults: () => SAMPLE_ROOM.settings,
  get_update_status: () => UPDATE_STATUS,
  // Phone issue 3.3: the folder browser and the repository line of the wizard.
  inspect_repo: (args) => sampleRepo(String(args.path)),
  list_folders: (args) => {
    const query = args.query as { path: string | null } | undefined;
    return sampleFolders(query?.path ?? null);
  },
  list_models: () => ({ models: [], fromFallback: false }),
  list_approvals: () => SAMPLE_APPROVALS,
  // Phone issue 3.3: the "Always allow" rules of the Edit dialog, and a
  // template with a long brief (invented data).
  list_approval_rules: (args) => [
    {
      id: "rule-1",
      memberId: String(args.memberId),
      tool: "Shell",
      input: JSON.stringify({ command: "pnpm test --filter parser -- --run --reporter verbose" }),
      createdAt: 1_767_000_000_000,
      kind: "exact",
      starts: [],
      unsandboxed: false,
    },
    {
      id: "rule-2",
      memberId: String(args.memberId),
      tool: "Shell",
      input: JSON.stringify({ command: "git status" }),
      createdAt: 1_767_000_100_000,
      kind: "prefix",
      starts: [
        ["git", "status"],
        ["git", "diff"],
      ],
      unsandboxed: false,
    },
  ],
  list_providers: () => SAMPLE_PROVIDERS,
  list_rooms: () => [room, SECOND_ROOM],
  list_templates: () => [
    {
      id: "template-1",
      name: "Parser review",
      agentCount: 2,
      brief:
        "One agent fixes the date parser, and one agent reviews each change. The reviewer runs the tests of each format and asks for a test for each bug that it finds.",
    },
  ],
  mark_room_read: () => null,
  post_message: post,
  read_messages: (args) => {
    if (args.roomId === SECOND_ROOM_ID) return [];
    const after = typeof args.afterSeq === "number" ? args.afterSeq : 0;
    return messages.filter((message) => message.seq > after);
  },
  read_room_events: () => [],
  // Phone issue 3.2: two turns of `builder`, with the preview that the call asks for.
  read_transcript: (args) =>
    args.memberId === "builder" && args.beforeTurnId === null
      ? sampleTurns(typeof args.resultPreviewBytes === "number" ? args.resultPreviewBytes : 16_384)
      : [],
  read_turn_row: () => ({ idx: 1, kind: "tool_result", payload: JSON.stringify(LONG_RESULT) }),
};

export const transport: Transport = {
  call: <T>(command: string, args: InvokeArgs): Promise<T> =>
    watchLocked(answerOf<T>(command, args)),
  listen: (event, handler): Promise<UnlistenFn> => {
    let set = listeners.get(event);
    if (set === undefined) {
      set = new Set();
      listeners.set(event, set);
    }
    set.add(handler);
    return Promise.resolve(() => {
      set.delete(handler);
    });
  },
};

function answerOf<T>(command: string, args: InvokeArgs): Promise<T> {
  if (isPhoneCommand(command) && phone.knows(command)) {
    try {
      return Promise.resolve(phone.call(command, args) as T);
    } catch (error: unknown) {
      return Promise.reject(error);
    }
  }
  const answer = ANSWERS[command as CommandName];
  if (answer === undefined) {
    // The shape of the `CommandError` of the core.
    return Promise.reject({
      kind: "unavailable",
      message: `The phone preview in a browser has no core for "${command}".`,
    });
  }
  try {
    return Promise.resolve(answer(args) as T);
  } catch (error: unknown) {
    return Promise.reject(error);
  }
}
