// Typed wrappers for the Tauri commands in src-tauri/src/commands/. The UI
// calls the core only through these functions (docs/design.md, section 8.2).
//
// Tauri reads the arguments of a command by their camelCase names: the Rust
// argument `room_id` is `roomId` here.

import { type InvokeArgs, invoke } from "@tauri-apps/api/core";
import type { AppInfo } from "../bindings/AppInfo";
import type { MemberId } from "../bindings/MemberId";
import type { MessageDraft } from "../bindings/MessageDraft";
import type { MessageView } from "../bindings/MessageView";
import type { NewRoom } from "../bindings/NewRoom";
import type { PostReceipt } from "../bindings/PostReceipt";
import type { ProviderStatus } from "../bindings/ProviderStatus";
import type { RoomId } from "../bindings/RoomId";
import type { RoomSnapshot } from "../bindings/RoomSnapshot";
import type { RoomSummary } from "../bindings/RoomSummary";
import { toCoreError } from "./errors";

/**
 * The names of the Tauri commands. Keep them equal to src-tauri/src/command_list.rs.
 * A test checks it. Keep one entry on each line, in alphabetical order.
 */
export const COMMANDS = {
  appInfo: "app_info",
  createRoom: "create_room",
  getRoom: "get_room",
  listProviders: "list_providers",
  listRooms: "list_rooms",
  postMessage: "post_message",
  readMessages: "read_messages",
  retryMember: "retry_member",
} as const;

type CommandName = (typeof COMMANDS)[keyof typeof COMMANDS];

/** Calls a Tauri command. Rejects with a `CoreError`. */
async function call<T>(command: CommandName, args?: InvokeArgs): Promise<T> {
  try {
    return await invoke<T>(command, args);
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
