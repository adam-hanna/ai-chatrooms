// The events of the agent window (docs/design-agent-view.md, section 3.3;
// review P2-2 of PR #470).

import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, test } from "vitest";
import { type CoreEvent, EVENTS } from "../../core/events";
import { AGENT_WINDOW_EVENTS, onAgentWindowEvents } from "./api";

afterEach(() => {
  clearMocks();
});

/** Records the event name of each `listen` and `unlisten` call of the IPC. */
function recordListens(fail: string | null = null) {
  const listened: string[] = [];
  const unlistened: string[] = [];
  let id = 0;
  mockIPC((command, args) => {
    const event = (args as { event?: string }).event ?? "";
    if (command === "plugin:event|listen") {
      if (event === fail) throw new Error("no listener");
      listened.push(event);
      id += 1;
      return id;
    }
    if (command === "plugin:event|unlisten") {
      unlistened.push(event);
    }
    return null;
  });
  return { listened, unlistened };
}

describe("the events of the agent window", () => {
  test("are exactly the six events of section 3.3", async () => {
    const { listened } = recordListens();
    await onAgentWindowEvents(() => undefined);
    // #459, issue 5 (d): `room://event` for the marks.
    expect([...listened].sort()).toEqual([
      "core://resync",
      "member://activity",
      "member://changed",
      "room://changed",
      "room://deleted",
      "room://event",
    ]);
    expect([...listened].sort()).toEqual([...AGENT_WINDOW_EVENTS].sort());
    // No other event of the app.
    for (const name of Object.values(EVENTS)) {
      expect(listened.includes(name)).toBe(
        (AGENT_WINDOW_EVENTS as readonly string[]).includes(name),
      );
    }
  });

  test("a failed listener removes the others and rejects", async () => {
    const { listened, unlistened } = recordListens(EVENTS.roomChanged);
    await expect(onAgentWindowEvents(() => undefined)).rejects.toThrow("no listener");
    expect([...unlistened].sort()).toEqual([...listened].sort());
    expect(listened).toHaveLength(5);
  });

  test("each event comes to the handler with its name", async () => {
    mockIPC(() => null, { shouldMockEvents: true });
    const seen: CoreEvent[] = [];
    const unlisten = await onAgentWindowEvents((event) => seen.push(event));
    await emit(EVENTS.coreResync, { reason: "lost" });
    await emit(EVENTS.roomDeleted, { roomId: "r1" });
    await emit(EVENTS.messageAppended, { seq: 1 });
    expect(seen.map((event) => event.name)).toEqual([EVENTS.coreResync, EVENTS.roomDeleted]);
    unlisten();
  });
});
