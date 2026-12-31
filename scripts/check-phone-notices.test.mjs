// @vitest-environment node
// The check of the licence notices in a package of the phone app (#611).

import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { checkPhoneNotices, pickNotices } from "./check-phone-notices.mjs";
import { INPUTS_LINE, inputsHash } from "./third-party-notices.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const TARGET = "aarch64-linux-android";
const INPUTS = inputsHash();
const NOTICES = [
  `Third-party notices of AI Chatrooms phone app 1.0.0 (Rust target ${TARGET})`,
  "",
  `${INPUTS_LINE}${INPUTS}`,
  "",
  "Rust crates in the program: 1",
  "The Rust standard library in the program: 1",
  "npm packages in the user interface: 1",
  "Android libraries in the program: 1",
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

  test("a file that is not made from the inputs of this tree fails (an old file of the same target)", () => {
    const other = "0".repeat(64);
    expect(checkPhoneNotices(notices, program, TARGET, other)).toMatch(
      new RegExp(
        `made from other inputs \\(${INPUTS}\\), not from the inputs of this tree \\(${other}`,
      ),
    );
    const none = NOTICES.replace(`${INPUTS_LINE}${INPUTS}\n`, "");
    writeFileSync(notices, none);
    writeFileSync(program, none);
    expect(checkPhoneNotices(notices, program, TARGET)).toMatch(/has no line "Inputs: sha256:/);
  });

  test("the file of an Android target must list the Android libraries; an iOS file need not", () => {
    const ios = NOTICES.replace(TARGET, "aarch64-apple-ios").replace(
      "Android libraries in the program: 1\n",
      "",
    );
    writeFileSync(notices, ios);
    writeFileSync(program, ios);
    expect(checkPhoneNotices(notices, program, "aarch64-apple-ios")).toBeUndefined();
    const android = NOTICES.replace("Android libraries in the program: 1\n", "");
    writeFileSync(notices, android);
    writeFileSync(program, android);
    expect(checkPhoneNotices(notices, program, TARGET)).toMatch(/lists no Android libraries/);
    const zero = NOTICES.replace(
      "Android libraries in the program: 1",
      "Android libraries in the program: 0",
    );
    writeFileSync(notices, zero);
    writeFileSync(program, zero);
    expect(checkPhoneNotices(notices, program, TARGET)).toMatch(/lists no Android libraries/);
  });

  test("--pick: exactly one notices file in the package", () => {
    expect(pickNotices(["classes.dex", "assets/THIRD-PARTY-NOTICES.txt", ""])).toEqual({
      path: "assets/THIRD-PARTY-NOTICES.txt",
    });
    expect(pickNotices(["THIRD-PARTY-NOTICES.txt"])).toEqual({ path: "THIRD-PARTY-NOTICES.txt" });
    expect(pickNotices(["classes.dex", "assets/X-THIRD-PARTY-NOTICES.txt"]).problem).toBe(
      "the package does not hold exactly one THIRD-PARTY-NOTICES.txt (found 0)",
    );
    expect(
      pickNotices(["assets/THIRD-PARTY-NOTICES.txt", "res/raw/THIRD-PARTY-NOTICES.txt"]).problem,
    ).toBe(
      "the package does not hold exactly one THIRD-PARTY-NOTICES.txt (found 2: assets/THIRD-PARTY-NOTICES.txt, res/raw/THIRD-PARTY-NOTICES.txt)",
    );
    const script = join(root, "scripts", "check-phone-notices.mjs");
    // The last column of `unzip -l`, as check-apk.sh gives it.
    const listing = [
      "Archive:  app.apk",
      "  Length      Date    Time    Name",
      "---------  ---------- -----   ----",
      "      123  2026-12-31 00:00   assets/THIRD-PARTY-NOTICES.txt",
      "      456  2026-12-31 00:00   classes.dex",
      "---------                     -------",
      "      579                     2 files",
    ]
      .map((line) => line.split(/\s+/).at(-1))
      .join("\n");
    const one = spawnSync("node", [script, "--pick"], { input: listing, encoding: "utf8" });
    expect(one.status, one.stderr).toBe(0);
    expect(one.stdout).toBe("assets/THIRD-PARTY-NOTICES.txt\n");
    const two = spawnSync("node", [script, "--pick"], {
      input: `${listing}\nassets/sub/THIRD-PARTY-NOTICES.txt\n`,
      encoding: "utf8",
    });
    expect(two.status).toBe(1);
    expect(two.stderr).toContain("found 2");
    const none = spawnSync("node", [script, "--pick"], {
      input: "classes.dex\n",
      encoding: "utf8",
    });
    expect(none.status).toBe(1);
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
      // The count of the notices files is the one of --pick.
      expect(text, name).toMatch(/if ! notices=\$\(.* \| node "\$check" --pick\)/);
    }
  });
});
