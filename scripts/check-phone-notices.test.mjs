// @vitest-environment node
// The check of the licence notices in a package of the phone app (#611).

import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { checkPhoneNotices } from "./check-phone-notices.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const TARGET = "aarch64-linux-android";
const NOTICES = [
  `Third-party notices of AI Chatrooms phone app 1.0.0 (Rust target ${TARGET})`,
  "",
  "Rust crates in the program: 1",
  "The Rust standard library in the program: 1",
  "npm packages in the user interface: 1",
  "",
  "tokio 1.0.0",
  "  Licence: MIT",
  "",
].join("\n");

let dir;
let notices;
let program;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "aichatrooms-phone-notices-"));
  notices = join(dir, "THIRD-PARTY-NOTICES.txt");
  program = join(dir, "libapp.so");
  writeFileSync(notices, NOTICES);
  writeFileSync(
    program,
    Buffer.concat([Buffer.from([0, 1, 2]), Buffer.from(NOTICES), Buffer.from([0])]),
  );
});

afterEach(() => {
  rmSync(dir, { recursive: true, force: true });
});

describe("the notices of a phone package", () => {
  test("a file of the target whose whole text is in the program passes", () => {
    expect(checkPhoneNotices(notices, program, TARGET)).toBeUndefined();
  });

  test("a missing or empty file fails", () => {
    expect(checkPhoneNotices(join(dir, "none.txt"), program, TARGET)).toMatch(/no notices file/);
    expect(checkPhoneNotices(dir, program, TARGET)).toMatch(/no notices file/);
    writeFileSync(notices, "");
    expect(checkPhoneNotices(notices, program, TARGET)).toMatch(/is empty/);
  });

  test("a file that is not a notices file with crates and npm packages fails", () => {
    writeFileSync(notices, "Some other text\n");
    expect(checkPhoneNotices(notices, program, TARGET)).toMatch(/does not start with/);
    writeFileSync(notices, NOTICES.replace("npm packages in the user interface: 1", ""));
    expect(checkPhoneNotices(notices, program, TARGET)).toMatch(/lists no npm packages/);
  });

  test("the file of another target fails", () => {
    expect(checkPhoneNotices(notices, program, "aarch64-apple-ios")).toMatch(
      /not the file of the target aarch64-apple-ios/,
    );
  });

  test("a program that does not hold the whole text fails", () => {
    expect(checkPhoneNotices(notices, join(dir, "none"), TARGET)).toMatch(/no program/);
    // Only a part of the text: the first line, but not the rest.
    writeFileSync(program, Buffer.from(`${NOTICES.split("\n")[0]}\n`));
    expect(checkPhoneNotices(notices, program, TARGET)).toMatch(/does not hold the text/);
    writeFileSync(program, Buffer.from(NOTICES.replace("tokio", "tokyo")));
    expect(checkPhoneNotices(notices, program, TARGET)).toMatch(/does not hold the text/);
  });

  test("the command line exits 1 on a failure and 0 on a pass", () => {
    const script = join(root, "scripts", "check-phone-notices.mjs");
    const pass = spawnSync("node", [script, notices, program, TARGET], { encoding: "utf8" });
    expect(pass.status, pass.stderr).toBe(0);
    expect(pass.stdout).toContain("are in the package and in its program");
    const fail = spawnSync("node", [script, notices, program, "aarch64-apple-ios"], {
      encoding: "utf8",
    });
    expect(fail.status).toBe(1);
    expect(fail.stderr).toContain("check-phone-notices: the notices file is not the file");
    expect(spawnSync("node", [script, notices], { encoding: "utf8" }).status).toBe(2);
  });

  test("check-apk.sh and check-ipa.sh run the check on the file and the program", () => {
    for (const name of ["check-apk.sh", "check-ipa.sh"]) {
      const text = readFileSync(join(root, "mobile", "scripts", name), "utf8");
      expect(text, name).toContain("scripts/check-phone-notices.mjs");
      expect(text, name).toContain("THIRD-PARTY-NOTICES.txt");
    }
  });
});
