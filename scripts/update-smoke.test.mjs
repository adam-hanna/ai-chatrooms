// @vitest-environment node
// The rules of .github/workflows/update-smoke.yml (docs/design-updater.md,
// section 12.3, issue U8), and the helpers of scripts/update-smoke.mjs that
// read the log of the app. The test reads the workflow as text.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import { field, isLine, linesOf, lineTime, RUN_LIMIT_MS, samePath } from "./update-smoke.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const workflow = readFileSync(
  join(root, ".github", "workflows", "update-smoke.yml"),
  "utf8",
).replace(/\r\n/g, "\n");
const lines = workflow.split("\n");
/** The lines with no comment. */
const code = lines.filter((line) => !/^\s*#/.test(line)).map((line) => line.replace(/\s+#.*$/, ""));

/** The lines of the block under `key` at `indent` spaces, with no comment. */
function blockOf(key, indent) {
  const start = code.indexOf(`${" ".repeat(indent)}${key}:`);
  expect(start, `no block ${key}`).toBeGreaterThanOrEqual(0);
  const block = [];
  for (const line of code.slice(start + 1)) {
    if (line.trim() !== "" && line.search(/\S/) <= indent) {
      break;
    }
    if (line.trim() !== "") {
      block.push(line);
    }
  }
  return block;
}

/** The value of `timeout-minutes` of the step with this name. */
function stepTimeout(name) {
  const start = code.findIndex((line) => line.trim() === `- name: ${name}`);
  expect(start, `no step ${name}`).toBeGreaterThanOrEqual(0);
  for (const line of code.slice(start + 1)) {
    if (line.trim().startsWith("- ")) {
      break;
    }
    const value = /^\s+timeout-minutes: (\d+)$/.exec(line)?.[1];
    if (value !== undefined) {
      return Number(value);
    }
  }
  return undefined;
}

describe("update-smoke.yml", () => {
  test("only workflow_dispatch and a pull request that changes the two smoke files start it", () => {
    expect(blockOf("on", 0)).toEqual([
      "  workflow_dispatch:",
      "  pull_request:",
      "    paths:",
      "      - .github/workflows/update-smoke.yml",
      "      - scripts/update-smoke.mjs",
    ]);
    expect(workflow).not.toMatch(/pull_request_target|workflow_run|schedule:|push:/);
  });

  test("it has only the permission to read the contents, at the top and in the job", () => {
    expect(blockOf("permissions", 0)).toEqual(["  contents: read"]);
    expect(blockOf("permissions", 4)).toEqual(["      contents: read"]);
    expect(code.filter((line) => /^\s*permissions:/.test(line))).toHaveLength(2);
  });

  test("it uses no secret, no environment, no id-token and no artifact", () => {
    const text = code.join("\n");
    expect(text).not.toMatch(/secrets\./);
    expect(text).not.toMatch(/^\s*environment:/m);
    expect(text).not.toMatch(/id-token/);
    expect(text).not.toMatch(/upload-artifact|actions\/cache\/save/);
    expect(text).not.toMatch(/TAURI_SIGNING_/);
  });

  test("each action is pinned to a commit SHA, and the checkout keeps no token", () => {
    const uses = code.filter((line) => /^\s*-?\s*uses:/.test(line));
    expect(uses.length).toBeGreaterThan(0);
    for (const line of uses) {
      expect(line).toMatch(/uses: [\w.-]+\/[\w.-]+@[0-9a-f]{40}$/);
    }
    expect(workflow).toMatch(
      /actions\/checkout@[0-9a-f]{40}[^\n]*\n\s+with:\n(?:\s+#[^\n]*\n)*\s+persist-credentials: false/,
    );
  });

  test("the job and each long step have a time limit, and the script limit is under the step limit", () => {
    expect(blockOf("smoke", 2).some((line) => /^ {4}timeout-minutes: \d+$/.test(line))).toBe(true);
    expect(stepTimeout("Install the system packages that Tauri and the test need")).toBeDefined();
    expect(stepTimeout("Build 0.0.1 and 0.0.2")).toBeDefined();
    const run = stepTimeout("Install 0.0.1 and update it to 0.0.2");
    expect(run).toBeDefined();
    // At least 2 minutes for the clean-up after the limit of the script.
    expect(RUN_LIMIT_MS).toBeLessThanOrEqual((run - 2) * 60_000);
  });

  test("the last step checks that the tree is as it was", () => {
    expect(workflow).toMatch(/- name: The tree is as it was\n\s+if: \$\{\{ !cancelled\(\) \}\}/);
  });
});

describe("the log helpers of update-smoke.mjs", () => {
  test("a quoted field gives its text with no escapes", () => {
    const line = '2026-12-30T18:00:00Z  INFO ai_chatrooms: the core starts version="0.0.2" pid=42';
    expect(field(line, "version")).toBe("0.0.2");
    expect(field(line, "pid")).toBe("42");
    expect(field('x: a b="say \\"hi\\"" c=1', "b")).toBe('say "hi"');
  });

  test("a field with no quotes keeps its spaces up to the next field", () => {
    const line =
      "2026-12-30T18:00:00Z  INFO ai_chatrooms::state: data directory data_dir=C:\\Users\\a b\\data source=Override";
    expect(field(line, "data_dir")).toBe("C:\\Users\\a b\\data");
    expect(field(line, "source")).toBe("Override");
    expect(field("x: starting name=AI Chatrooms version=0.0.1", "name")).toBe("AI Chatrooms");
  });

  test("the last field takes the rest of the line", () => {
    const line =
      "x: the download of the update failed error=the signature of the update is not valid: The signature was created with a different key";
    expect(field(line, "error")).toBe(
      "the signature of the update is not valid: The signature was created with a different key",
    );
    expect(field("x: offer version=0.0.2 action=OpenPage { reason: DebPackage }", "action")).toBe(
      "OpenPage { reason: DebPackage }",
    );
  });

  test("a missing field gives undefined, and a field name must match the whole name", () => {
    expect(field("x: the core is ready schema_version=1 pid=7", "version")).toBeUndefined();
    expect(field(undefined, "pid")).toBeUndefined();
  });

  test("a message matches only as the whole message", () => {
    const lines = [
      't  INFO a: the core starts version="0.0.1" pid=1',
      "t  INFO a: the core stops",
      "t  INFO a: the core stops for the install to=0.0.2",
    ];
    expect(isLine(lines[1], "the core stops")).toBe(true);
    expect(isLine(lines[2], "the core stops")).toBe(false);
    expect(linesOf(lines, "the core stops for the install")).toEqual([lines[2]]);
  });

  test("a path compare ignores the case only on Windows", () => {
    expect(samePath("/a/B", "/a/B")).toBe(true);
    expect(samePath("/a/B", "/a/b")).toBe(process.platform === "win32");
    expect(samePath(undefined, "/a")).toBe(false);
  });

  test("the time of a log line is read in ms, with the microseconds cut", () => {
    const signal =
      "2026-12-30T21:57:04.188163Z  INFO ai_chatrooms::process::manager: exit signal: the app ends gracefully signal=15";
    const installed =
      "2026-12-30T21:57:05.538900Z  INFO ai_chatrooms::update: the update is installed; the app starts again to=0.0.2";
    expect(lineTime(installed) - lineTime(signal)).toBe(1350);
    expect(lineTime("2026-12-30T21:57:04Z  INFO a: b")).toBe(Date.parse("2026-12-30T21:57:04Z"));
    expect(lineTime("no time here")).toBeUndefined();
    expect(lineTime(undefined)).toBeUndefined();
  });
});
