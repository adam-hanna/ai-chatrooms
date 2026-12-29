// The size of the prompts of a room (docs/design-m5.md, sections 12.2 and
// 15.2). The hub checks the limit (`MAX_ROSTER_PROMPT_BYTES`). The UI only
// shows the size, so that the user sees it before a save.

import type { MemberView } from "../../bindings/MemberView";

/** The limit of the prompts of the active agents of one room, with the moderator: 64 KiB. */
export const ROOM_PROMPT_LIMIT_BYTES = 64 * 1024;

/** The limit in the texts of the UI. */
export const ROOM_PROMPT_LIMIT_KB = ROOM_PROMPT_LIMIT_BYTES / 1024;

const encoder = new TextEncoder();

/** The bytes of a text in UTF-8, as the hub counts them. */
export function textBytes(text: string): number {
  return encoder.encode(text).length;
}

/**
 * A count of bytes in KB, with one decimal, rounded up: a total of one byte
 * over the limit does not show as the limit. A whole number has no decimal.
 */
export function kbText(bytes: number): string {
  const tenths = Math.ceil((bytes * 10) / 1024);
  return tenths % 10 === 0 ? String(tenths / 10) : (tenths / 10).toFixed(1);
}

/**
 * The bytes of the prompts of the active agents of a room (also the
 * moderator), but the member `except`. The dialog adds the prompt of its
 * form.
 */
export function otherPromptBytes(
  members: readonly MemberView[],
  except: string | null = null,
): number {
  return members
    .filter((member) => member.kind === "agent" && !member.removed && member.id !== except)
    .reduce((sum, member) => sum + member.promptBytes, 0);
}

/** The size line under the prompt: "Prompts of the room: {n} of 64 KB." */
export function roomPromptLine(bytes: number): string {
  return `Prompts of the room: ${kbText(bytes)} of ${ROOM_PROMPT_LIMIT_KB} KB.`;
}

/**
 * The first line under the prompt of each dialog. Issue #428: the card of
 * the moderator holds each prompt; an ordinary agent gets a prompt of
 * another member only from `members(prompts: true)`.
 */
export const PROMPT_SHARED_NOTE =
  "The moderator sees this prompt. Each agent can read it with the members tool.";
