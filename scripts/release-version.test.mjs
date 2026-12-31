// @vitest-environment node
// The tests of scripts/release-version.mjs (docs/design-phone.md, sections
// 7.5 and 20.1; issue #531). The git cases make a new repository in a
// temporary folder, with no remote and no network.

import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import {
  cargoVersion,
  checkPhoneVersion,
  checkRelease,
  checkSnapshot,
  confVersion,
  firstReleaseTag,
  ReleaseVersionError,
  SNAPSHOT,
  snapshotEntries,
} from "./release-version.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const cargo = (version, extra = "") =>
  `[package]\nname = "x"\nversion = "${version}"\n${extra}\n[dependencies]\nserde = { version = "1" }\n`;
const conf = (version) => `{\n  "identifier": "x",\n  "version": "${version}"\n}\n`;
const SNAP = "# The snapshot\n# comment\nprotocol 1\ncommand.a read always\nevent.b phone\n";

describe("the version of the phone app", () => {
  test("reads the version of the [package] table only", () => {
    const text = `[workspace]\nversion = "9.9.9"\n\n${cargo("0.2.1")}[dev-dependencies]\nversion = "1.0.0"\n`;
    expect(cargoVersion(text, "Cargo.toml")).toBe("0.2.1");
    expect(() => cargoVersion('[dependencies]\nversion = "1"\n', "Cargo.toml")).toThrow(
      /Cargo\.toml has no version in its \[package\] table/,
    );
  });

  test("passes with the same version and refuses another one", () => {
    expect(checkPhoneVersion(cargo("0.2.0"), cargo("0.2.0"), conf("0.2.0"))).toBe("0.2.0");
    expect(() => checkPhoneVersion(cargo("0.2.1"), cargo("0.2.0"), conf("0.2.1"))).toThrow(
      /The phone app has the version 0\.2\.0 in mobile\/src-tauri\/Cargo\.toml, but the desktop app has 0\.2\.1/,
    );
    expect(() => checkPhoneVersion(cargo("0.2.1"), cargo("0.2.1"), conf("0.2.0"))).toThrow(
      /The phone app has the version 0\.2\.0 in mobile\/src-tauri\/tauri\.conf\.json, but the desktop app has 0\.2\.1/,
    );
  });

  test("refuses a tauri.conf.json with no version (the CLI would give 1.0.0)", () => {
    expect(confVersion(conf("0.2.0-rc.1"), "tauri.conf.json")).toBe("0.2.0-rc.1");
    expect(() => confVersion('{"identifier": "x"}', "tauri.conf.json")).toThrow(
      /tauri\.conf\.json has no version\. The Tauri CLI then gives the phone app the version 1\.0\.0/,
    );
    expect(() => confVersion("{", "tauri.conf.json")).toThrow(/is not valid JSON/);
  });

  test("the three files of this tree have the same version", () => {
    const read = (file) => readFileSync(join(root, file), "utf8");
    expect(() =>
      checkPhoneVersion(
        read("src-tauri/Cargo.toml"),
        read("mobile/src-tauri/Cargo.toml"),
        read("mobile/src-tauri/tauri.conf.json"),
      ),
    ).not.toThrow();
  });
});

describe("the first release of a minor version", () => {
  test.each([
    ["0.2.0", null],
    ["0.2.0-rc.1", null],
    ["1.0.0", null],
    ["0.2.1", "v0.2.0"],
    ["0.2.13", "v0.2.0"],
    ["0.2.1-rc.2", "v0.2.0"],
    ["10.4.7", "v10.4.0"],
  ])("%s: %s", (version, tag) => {
    expect(firstReleaseTag(version)).toBe(tag);
  });

  test("refuses a version of another form", () => {
    for (const version of ["0.2", "v0.2.1", "0.02.1", "0.2.1.4", ""]) {
      expect(() => firstReleaseTag(version), version).toThrow(ReleaseVersionError);
    }
  });
});

describe("the snapshot of a patch release", () => {
  test("the entries leave out comments and blank lines", () => {
    expect(snapshotEntries(`${SNAP}\n\n`)).toEqual([
      "protocol 1",
      "command.a read always",
      "event.b phone",
    ]);
  });

  test("a release X.Y.0 needs no compare", () => {
    expect(checkSnapshot({ version: "0.3.0", tag: null, oldText: null, newText: SNAP })).toMatch(
      /starts its minor version/,
    );
  });

  test("a tag with no snapshot has nothing to keep", () => {
    expect(
      checkSnapshot({ version: "0.1.1", tag: "v0.1.0", oldText: null, newText: SNAP }),
    ).toMatch(/v0\.1\.0 has no src-tauri\/remote\/surface\.snapshot\.txt/);
  });

  test("the same entries pass, also with other comments", () => {
    const other = SNAP.replace("# comment\n", "# another comment\n\n");
    expect(
      checkSnapshot({ version: "0.2.1", tag: "v0.2.0", oldText: SNAP, newText: other }),
    ).toMatch(/the same as at v0\.2\.0/);
  });

  test.each([
    ["an added entry", `${SNAP}command.c change when\n`, "+ command.c change when"],
    ["a removed entry", SNAP.replace("event.b phone\n", ""), "- event.b phone"],
    [
      "a changed entry",
      SNAP.replace("command.a read always", "command.a read never"),
      "+ command.a read never",
    ],
  ])("%s fails and shows the difference", (_, newText, line) => {
    expect(() =>
      checkSnapshot({ version: "0.2.4", tag: "v0.2.0", oldText: SNAP, newText }),
    ).toThrow(
      new RegExp(
        `patch release 0\\.2\\.4 changes the snapshot[\\s\\S]*${line.replace(/[+.]/g, "\\$&")}`,
      ),
    );
  });

  test("a long difference shows at most 20 lines", () => {
    const many = Array.from({ length: 30 }, (_, index) => `binding.T${index}.ts ${index}`);
    let message = "";
    try {
      checkSnapshot({
        version: "0.2.1",
        tag: "v0.2.0",
        oldText: SNAP,
        newText: `${SNAP}${many.join("\n")}\n`,
      });
    } catch (error) {
      message = error.message;
    }
    expect(message).toContain("(and 10 more lines)");
    expect(message.split("\n").filter((line) => line.startsWith("  + "))).toHaveLength(20);
  });
});

// A repository with a tag v0.2.0 and a tree of a later version.
describe.runIf(spawnSync("git", ["--version"]).status === 0)("checkRelease in a repository", () => {
  let folder;
  const run = (...args) => {
    const result = spawnSync("git", ["-C", folder, ...args], {
      encoding: "utf8",
      env: {
        ...process.env,
        GIT_AUTHOR_NAME: "Test",
        GIT_AUTHOR_EMAIL: "test@example.invalid",
        GIT_COMMITTER_NAME: "Test",
        GIT_COMMITTER_EMAIL: "test@example.invalid",
        GIT_CONFIG_NOSYSTEM: "1",
        GIT_CONFIG_GLOBAL: "/dev/null",
      },
    });
    expect(result.status, result.stderr).toBe(0);
  };
  const write = (file, text) => {
    mkdirSync(dirname(join(folder, file)), { recursive: true });
    writeFileSync(join(folder, file), text);
  };
  const tree = (version, snapshot) => {
    write("src-tauri/Cargo.toml", cargo(version));
    write("mobile/src-tauri/Cargo.toml", cargo(version));
    write("mobile/src-tauri/tauri.conf.json", conf(version));
    if (snapshot !== undefined) {
      write(SNAPSHOT, snapshot);
    }
  };
  const commit = (message) => {
    run("add", "-A");
    run("commit", "-q", "--no-gpg-sign", "-m", message);
  };

  beforeEach(() => {
    folder = mkdtempSync(join(tmpdir(), "release-version-"));
    run("init", "-q");
  });
  afterEach(() => {
    rmSync(folder, { recursive: true, force: true });
  });

  test("a patch with the snapshot of its tag passes", () => {
    tree("0.2.0", SNAP);
    commit("0.2.0");
    run("tag", "v0.2.0");
    tree("0.2.1", SNAP.replace("# comment", "# new comment"));
    expect(checkRelease(folder)).toEqual([
      "The phone app has the version 0.2.1 of the desktop app",
      "The snapshot of the phone protocol is the same as at v0.2.0",
    ]);
  });

  test("a patch with another snapshot fails", () => {
    tree("0.2.0", SNAP);
    commit("0.2.0");
    run("tag", "v0.2.0");
    tree("0.2.2-rc.1", `${SNAP}command.new read always\n`);
    expect(() => checkRelease(folder)).toThrow(/\+ command\.new read always/);
  });

  test("a patch with no tag of its minor version fails", () => {
    tree("0.2.1", SNAP);
    commit("0.2.1");
    expect(() => checkRelease(folder)).toThrow(
      /The first release v0\.2\.0 of this minor version has no tag/,
    );
  });

  test("a patch of a minor version from before the snapshot passes", () => {
    tree("0.1.0");
    commit("0.1.0");
    run("tag", "v0.1.0");
    tree("0.1.1", SNAP);
    expect(checkRelease(folder)[1]).toMatch(/v0\.1\.0 has no/);
  });

  test("a phone version that differs fails first", () => {
    tree("0.3.0", SNAP);
    write("mobile/src-tauri/Cargo.toml", cargo("0.2.9"));
    expect(() => checkRelease(folder)).toThrow(/The phone app has the version 0\.2\.9/);
  });

  test("the command line prints each check, or one FAIL line and exit code 1", () => {
    // The script checks the tree of this repository. The checkout of CI has no
    // tags, so a patch version there can fail: the test checks only the form.
    const script = join(root, "scripts", "release-version.mjs");
    const result = spawnSync(process.execPath, [script], { encoding: "utf8" });
    if (result.status === 0) {
      expect(result.stdout).toMatch(
        /^release-version: The phone app has the version [^\n]*\nrelease-version: [^\n]+\n$/,
      );
    } else {
      expect(result.status).toBe(1);
      expect(result.stderr).toMatch(/^release-version: FAIL: /);
    }
  });
});
