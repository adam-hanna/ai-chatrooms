// The commands of the phone itself (phone issue 4.1): the list equals the one
// source, `mobile/src-tauri/src/command_list.rs`, and no name is also a
// command of the computer (a call would go to the wrong side).

import { describe, expect, test } from "vitest";
import { COMMANDS } from "../../core/commands";
import { isPhoneCommand, PHONE_COMMANDS } from "./phoneCommands";

const SOURCES = import.meta.glob("../../../mobile/src-tauri/src/command_list.rs", {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

function phoneRustCommands(): string[] {
  const source = Object.values(SOURCES)[0];
  if (source === undefined) throw new Error("no command_list.rs of the phone");
  const body = /command_list!\s*\{([^}]*)\}/.exec(source)?.[1];
  if (body === undefined) throw new Error("no command_list! block");
  return body
    .split(",")
    .map((name) => name.trim())
    .filter((name) => name.length > 0);
}

describe("the commands of the phone", () => {
  test("equal the list of the phone Rust, but remote_call", () => {
    const rust = phoneRustCommands();
    expect(rust).toContain("remote_call");
    expect([...PHONE_COMMANDS]).toEqual(rust.filter((name) => name !== "remote_call"));
  });

  test("no name is a command of the computer", () => {
    const desktop = new Set<string>(Object.values(COMMANDS));
    expect(PHONE_COMMANDS.filter((name) => desktop.has(name))).toEqual([]);
    expect(desktop.has("remote_call")).toBe(false);
  });

  test("isPhoneCommand knows only these names", () => {
    for (const name of PHONE_COMMANDS) expect(isPhoneCommand(name)).toBe(true);
    expect(isPhoneCommand("list_rooms")).toBe(false);
    expect(isPhoneCommand("remote_call")).toBe(false);
    expect(isPhoneCommand("toString")).toBe(false);
  });
});
