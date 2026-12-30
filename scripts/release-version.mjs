// The version check of the phone app for a release (docs/design-phone.md,
// sections 7.5 and 20.1; issue #531). The job `version` of release.yml runs
// it before the long builds start.
//
// 1. The phone app has the version of the desktop app: `version` of
//    mobile/src-tauri/Cargo.toml and `version` of
//    mobile/src-tauri/tauri.conf.json equal `version` of
//    src-tauri/Cargo.toml. On a phone, the Tauri CLI takes the version of
//    the app (iOS CFBundleShortVersionString, Android versionName and
//    versionCode) only from tauri.conf.json.
// 2. A patch release keeps the snapshot of its minor version. The phone runs
//    its own copy of the UI and of the binding types, and a phone and a
//    computer connect only with the same major and minor version (section
//    7.5). So the snapshot of the phone protocol
//    (src-tauri/remote/surface.snapshot.txt) of a version X.Y.Z with Z > 0
//    must equal the snapshot of the first release X.Y.0 of its minor version,
//    at the tag vX.Y.0. A pre-release counts as its version: 0.2.1-rc.1 is a
//    patch of 0.2. The comment lines of the file do not count. When the tag
//    has no snapshot file (a minor version from before the phone app), there
//    is nothing to keep, and the check passes.
//
// Usage:
//
//   node scripts/release-version.mjs [--fetch]
//
// With --fetch, the script first fetches the tag vX.Y.0 from `origin` (the
// checkout of the job has no tags). It prints one line for each check, and
// exits with 1 and the reason when a check fails.

import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

export const SNAPSHOT = "src-tauri/remote/surface.snapshot.txt";
const DESKTOP_CARGO = "src-tauri/Cargo.toml";
const PHONE_CARGO = "mobile/src-tauri/Cargo.toml";
const PHONE_CONF = "mobile/src-tauri/tauri.conf.json";
const VERSION = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?$/;
// The most lines of a difference that an error shows.
const SHOWN_LINES = 20;

export class ReleaseVersionError extends Error {}

function refuse(message) {
  throw new ReleaseVersionError(message);
}

/** The `version` of the `[package]` table of a Cargo.toml text. */
export function cargoVersion(text, file) {
  let inPackage = false;
  for (const line of text.split(/\r?\n/)) {
    const table = /^\s*\[([^\]]*)\]\s*$/.exec(line);
    if (table !== null) {
      inPackage = table[1].trim() === "package";
      continue;
    }
    const value = /^version\s*=\s*"([^"]*)"\s*$/.exec(line);
    if (inPackage && value !== null) {
      return value[1];
    }
  }
  return refuse(`${file} has no version in its [package] table`);
}

/** The `version` of a tauri.conf.json text. */
export function confVersion(text, file) {
  let config;
  try {
    config = JSON.parse(text);
  } catch (error) {
    return refuse(`${file} is not valid JSON: ${error.message}`);
  }
  if (typeof config?.version !== "string") {
    return refuse(
      `${file} has no version. The Tauri CLI then gives the phone app the version 1.0.0.`,
    );
  }
  return config.version;
}

/** Check 1: the phone app has the version of the desktop app. */
export function checkPhoneVersion(desktopCargo, phoneCargo, phoneConf) {
  const desktop = cargoVersion(desktopCargo, DESKTOP_CARGO);
  const found = [
    [PHONE_CARGO, cargoVersion(phoneCargo, PHONE_CARGO)],
    [PHONE_CONF, confVersion(phoneConf, PHONE_CONF)],
  ];
  for (const [file, phone] of found) {
    if (phone !== desktop) {
      refuse(
        `The phone app has the version ${phone} in ${file}, but the desktop app has ${desktop} in ${DESKTOP_CARGO}. Give ${PHONE_CARGO}, ${PHONE_CONF} and ${DESKTOP_CARGO} the same version (docs/design-phone.md, section 20.1).`,
      );
    }
  }
  return desktop;
}

/**
 * The tag of the first release of the minor version of `version`, or `null`
 * for a version X.Y.0 (and its pre-releases), which starts its minor version.
 */
export function firstReleaseTag(version) {
  const match = VERSION.exec(version);
  if (match === null) {
    return refuse(`The version ${version} is not of the form MAJOR.MINOR.PATCH`);
  }
  const [, major, minor, patch] = match;
  return patch === "0" ? null : `v${major}.${minor}.0`;
}

/** The entry lines of a snapshot text: no comment line and no blank line. */
export function snapshotEntries(text) {
  return text
    .split(/\r?\n/)
    .map((line) => line.trimEnd())
    .filter((line) => line !== "" && !line.startsWith("#"));
}

/**
 * Check 2. `oldText` is the snapshot at the tag, or `null` when the tag has
 * no snapshot file. Returns the line to print.
 */
export function checkSnapshot({ version, tag, oldText, newText }) {
  if (tag === null) {
    return `${version} starts its minor version: its snapshot is the snapshot of the minor version`;
  }
  if (oldText === null) {
    return `${tag} has no ${SNAPSHOT}: the minor version has no phone protocol to keep`;
  }
  const oldEntries = snapshotEntries(oldText);
  const newEntries = snapshotEntries(newText);
  const oldSet = new Set(oldEntries);
  const newSet = new Set(newEntries);
  const removed = oldEntries.filter((line) => !newSet.has(line));
  const added = newEntries.filter((line) => !oldSet.has(line));
  if (removed.length === 0 && added.length === 0 && oldEntries.length === newEntries.length) {
    return `The snapshot of the phone protocol is the same as at ${tag}`;
  }
  const shown = [...removed.map((line) => `- ${line}`), ...added.map((line) => `+ ${line}`)];
  const more =
    shown.length > SHOWN_LINES ? `\n  (and ${shown.length - SHOWN_LINES} more lines)` : "";
  return refuse(
    `The patch release ${version} changes the snapshot of the phone protocol (${SNAPSHOT}) of the first release ${tag} of its minor version. A phone of ${tag} would then run with types that differ from the computer. Make the change in the next minor version (docs/design-phone.md, section 7.5). The difference:\n${shown
      .slice(0, SHOWN_LINES)
      .map((line) => `  ${line}`)
      .join("\n")}${more}`,
  );
}

function git(root, args) {
  return spawnSync("git", ["-C", root, ...args], { encoding: "utf8" });
}

/** The snapshot at `tag`, or `null` when the tag has no snapshot file. */
export function snapshotAtTag(root, tag) {
  const ref = git(root, ["rev-parse", "--verify", "--quiet", `refs/tags/${tag}^{commit}`]);
  if (ref.status !== 0) {
    return refuse(
      `The first release ${tag} of this minor version has no tag in the repository, so the snapshot cannot be compared`,
    );
  }
  const exists = git(root, ["cat-file", "-e", `${tag}:${SNAPSHOT}`]);
  if (exists.status !== 0) {
    return null;
  }
  const shown = git(root, ["show", `${tag}:${SNAPSHOT}`]);
  if (shown.status !== 0) {
    return refuse(`git cannot read ${SNAPSHOT} at ${tag}`);
  }
  return shown.stdout;
}

/** Both checks on the tree at `root`. Returns the lines to print. */
export function checkRelease(root, { fetch = false } = {}) {
  const read = (file) => readFileSync(join(root, file), "utf8");
  const version = checkPhoneVersion(read(DESKTOP_CARGO), read(PHONE_CARGO), read(PHONE_CONF));
  const lines = [`The phone app has the version ${version} of the desktop app`];
  const tag = firstReleaseTag(version);
  if (tag !== null && fetch) {
    // A missing tag is not an error here: snapshotAtTag names it.
    git(root, [
      "fetch",
      "--quiet",
      "--no-tags",
      "--depth=1",
      "origin",
      `refs/tags/${tag}:refs/tags/${tag}`,
    ]);
  }
  const oldText = tag === null ? null : snapshotAtTag(root, tag);
  lines.push(checkSnapshot({ version, tag, oldText, newText: read(SNAPSHOT) }));
  return lines;
}

function main() {
  const { values } = parseArgs({ options: { fetch: { type: "boolean", default: false } } });
  const root = fileURLToPath(new URL("..", import.meta.url));
  try {
    for (const line of checkRelease(root, { fetch: values.fetch })) {
      console.log(`release-version: ${line}`);
    }
  } catch (error) {
    if (error instanceof ReleaseVersionError) {
      console.error(`release-version: FAIL: ${error.message}`);
      process.exit(1);
    }
    throw error;
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  main();
}
