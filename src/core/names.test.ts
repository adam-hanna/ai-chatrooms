// The command and event names exist twice: in Rust and here. These tests read
// the Rust sources as text and fail when the two sides do not agree. A name
// that is wrong here fails only at run time, with "not allowed" or with no event.

import { expect, test } from "vitest";
import commandList from "../../src-tauri/src/command_list.rs?raw";
import eventsSource from "../../src-tauri/src/events.rs?raw";
import { COMMANDS } from "./commands";
import { EVENTS } from "./events";

function rustCommandNames(source: string): string[] {
  const body = /command_list!\s*\{([^}]*)\}/.exec(source)?.[1];
  if (body === undefined) {
    throw new Error("command_list.rs has no command_list! { ... } block");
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

test("the UI knows exactly the events in events.rs", () => {
  const rust = rustEventNames(eventsSource);
  expect(rust.length).toBeGreaterThan(0);
  expect([...Object.values(EVENTS)].sort()).toEqual([...rust].sort());
});
