// The Maven libraries of the Android .apk (#611, docs/design-phone.md,
// section 20.1).
//
// Gradle compiles the Java and Kotlin libraries of Tauri, of each plugin and
// of the app template into the .apk. scripts/notices/android-libraries.json
// is the reviewed list of these libraries: the coordinates, the licence of
// each one (from its POM, checked by a person) and the content of the NOTICE
// file of each jar or aar that has one. scripts/third-party-notices.mjs puts
// them in the Android notices.
//
// The init script mobile/scripts/android-libraries.init.gradle writes the
// resolved release runtime classpath (the versions that Gradle selected) and
// runs `node scripts/android-libraries.mjs --check <file>` before the first
// task of the app module. The check fails on each library with no reviewed
// entry and on each reviewed entry that the build does not resolve.

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
export const LIBRARIES_FILE = join(root, "scripts", "notices", "android-libraries.json");

const COORDINATES = /^[A-Za-z0-9_.-]+:[A-Za-z0-9_.-]+:[A-Za-z0-9_.+-]+$/;

/** The coordinates `group:name:version` of a reviewed entry. */
export function coordinatesOf(library) {
  return `${library.group}:${library.name}:${library.version}`;
}

/** The lines of the list that the init script writes, checked. */
export function parseLibraryList(text) {
  const lines = text.split("\n").filter((line) => line.trim() !== "");
  for (const line of lines) {
    if (!COORDINATES.test(line)) {
      throw new Error(`android-libraries: "${line}" is not group:name:version`);
    }
  }
  return lines;
}

/** The reviewed file. */
export function readLibraries(file = LIBRARIES_FILE) {
  return JSON.parse(readFileSync(file, "utf8"));
}

/**
 * The differences between the libraries of the build (`group:name:version`)
 * and the reviewed entries. The versions are compared exactly: a version
 * that Gradle resolves higher than the declared one needs its own entry.
 */
export function compareLibraries(resolved, reviewed) {
  const problems = [];
  const known = new Set(reviewed.libraries.map(coordinatesOf));
  const built = new Set(resolved);
  for (const each of [...built].sort()) {
    if (!known.has(each)) {
      problems.push(
        `the build has ${each}, which has no reviewed entry in scripts/notices/android-libraries.json: read its POM (licence) and its jar or aar (NOTICE), then add an entry`,
      );
    }
  }
  for (const each of [...known].sort()) {
    if (!built.has(each)) {
      problems.push(
        `scripts/notices/android-libraries.json has ${each}, which the build does not have: remove the entry`,
      );
    }
  }
  return problems;
}

function main(argv) {
  if (argv.length !== 2 || argv[0] !== "--check") {
    console.error("usage: node scripts/android-libraries.mjs --check <list of group:name:version>");
    return 2;
  }
  let problems;
  let resolved;
  try {
    resolved = parseLibraryList(readFileSync(argv[1], "utf8"));
    problems = compareLibraries(resolved, readLibraries());
  } catch (error) {
    console.error(`android-libraries: FAIL: ${error.message}`);
    return 1;
  }
  for (const problem of problems) console.error(`android-libraries: FAIL: ${problem}`);
  if (problems.length > 0) return 1;
  console.log(
    `android-libraries: the ${resolved.length} libraries of the build are the reviewed libraries`,
  );
  return 0;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  process.exitCode = main(process.argv.slice(2));
}
