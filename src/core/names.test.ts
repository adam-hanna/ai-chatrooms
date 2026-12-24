// The command and event names exist twice: in Rust and here. These tests read
// the Rust sources as text and fail when the two sides do not agree. A name
// that is wrong here fails only at run time, with "not allowed" or with no event.

import { expect, test } from "vitest";
import commandList from "../../src-tauri/src/command_list.rs?raw";
import eventsSource from "../../src-tauri/src/events.rs?raw";
import { AGENT_WINDOW_COMMANDS, COMMANDS } from "./commands";
import { EVENTS } from "./events";

function rustCommandNames(source: string, list = "command_list"): string[] {
  const body = new RegExp(`(?<![a-z_])${list}!\\s*\\{([^}]*)\\}`).exec(source)?.[1];
  if (body === undefined) {
    throw new Error(`command_list.rs has no ${list}! { ... } block`);
  }
  return body
    .split(",")
    .map((name) => name.trim())
    .filter((name) => name.length > 0);
}

function rustEventNames(source: string): string[] {
  return [...source.matchAll(/pub const \w+: &str = "([^"]+)";/g)].map((match) => {
    const name = match[1];
    if (name === undefined) {
      throw new Error("an event constant has no value");
    }
    return name;
  });
}

test("the UI knows exactly the commands in command_list.rs", () => {
  const rust = rustCommandNames(commandList);
  expect(rust.length).toBeGreaterThan(0);
  expect([...Object.values(COMMANDS)].sort()).toEqual([...rust].sort());
});

test("command_list.rs has one command on each line, in alphabetical order", () => {
  // rustfmt does not read command_list.rs, so this test keeps the merge rule.
  const body = /command_list!\s*\{\n([^}]*)\}/.exec(commandList)?.[1] ?? "";
  const lines = body.split("\n").filter((line) => line.trim().length > 0);
  for (const line of lines) {
    expect(line).toMatch(/^ {4}[a-z][a-z0-9_]*,$/);
  }
  const names = rustCommandNames(commandList);
  expect(names).toEqual([...names].sort());
});

test("the UI knows exactly the events in events.rs", () => {
  const rust = rustEventNames(eventsSource);
  expect(rust.length).toBeGreaterThan(0);
  expect([...Object.values(EVENTS)].sort()).toEqual([...rust].sort());
});

// #459 (docs/design-agent-view.md, section 3.2): the second list, the
// commands of an agent window.
test("the UI knows exactly the agent window commands in command_list.rs", () => {
  const rust = rustCommandNames(commandList, "agent_window_commands");
  expect(rust.length).toBeGreaterThan(0);
  expect([...Object.values(AGENT_WINDOW_COMMANDS)].sort()).toEqual([...rust].sort());
  const all: readonly string[] = Object.values(COMMANDS);
  for (const name of rust) {
    expect(all).toContain(name);
  }
});

test("the agent window list has one command on each line, in alphabetical order", () => {
  const body = /agent_window_commands!\s*\{\n([^}]*)\}/.exec(commandList)?.[1] ?? "";
  const lines = body.split("\n").filter((line) => line.trim().length > 0);
  expect(lines.length).toBeGreaterThan(0);
  for (const line of lines) {
    expect(line).toMatch(/^ {4}[a-z][a-z0-9_]*,$/);
  }
  const names = rustCommandNames(commandList, "agent_window_commands");
  expect(names).toEqual([...names].sort());
});
