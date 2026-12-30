// The transport of the phone app (docs/design-phone.md, section 4.3, "Built
// in issue 0.3"). Issue 3.1 builds the phone Rust against it: each call goes
// to the command `remote_call` with the name and the arguments of the
// command, and each event comes under its desktop name with its payload.

import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, test } from "vitest";
import { EVENTS } from "../../core/events";
import { transport } from "./transport";

afterEach(() => {
  clearMocks();
});

describe("the phone transport", () => {
  test("a call goes to remote_call with the command and its arguments", async () => {
    const calls: [string, unknown][] = [];
    mockIPC((command, args) => {
      calls.push([command, args]);
      return [{ id: "r1" }];
    });
    await expect(transport.call("list_rooms", {})).resolves.toEqual([{ id: "r1" }]);
    await transport.call("post_message", { roomId: "r1", draft: { body: "x" } });
    expect(calls).toEqual([
      ["remote_call", { command: "list_rooms", args: {} }],
      ["remote_call", { command: "post_message", args: { roomId: "r1", draft: { body: "x" } } }],
    ]);
  });

  test("a rejection of the phone Rust comes to the caller as it is", async () => {
    mockIPC(() => {
      throw { kind: "unavailable", message: "no computer" };
    });
    await expect(transport.call("list_rooms", {})).rejects.toEqual({
      kind: "unavailable",
      message: "no computer",
    });
  });

  test("each event comes under its desktop name, until the listener stops", async () => {
    mockIPC(() => null, { shouldMockEvents: true });
    for (const name of Object.values(EVENTS)) {
      const seen: unknown[] = [];
      const stop = await transport.listen(name, (payload) => seen.push(payload));
      await emit(name, { name, n: 1 });
      stop();
      await emit(name, { name, n: 2 });
      expect(seen, name).toEqual([{ name, n: 1 }]);
    }
  });
});
