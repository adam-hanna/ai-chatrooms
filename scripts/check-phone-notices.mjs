// The check of the licence notices in a package of the phone app (#611).
// mobile/scripts/check-apk.sh and check-ipa.sh run it on the files that they
// take out of the .apk and the .ipa:
//
//   node scripts/check-phone-notices.mjs <notices file> <program> <Rust target>
//
// It fails when the notices file is missing or empty, when it is not a file
// of scripts/third-party-notices.mjs with crates and npm packages
// (`checkNoticesFile`), when it is the file of another target, when it is
// not made from the inputs of this tree (the line `Inputs: sha256:`), when
// the file of an Android target has no Android libraries, or when the
// program does not hold its whole text: the screen "This phone" shows the
// text that the build put in the program (mobile/src-tauri/src/licences.rs).
//
//   ... | node scripts/check-phone-notices.mjs --pick
//
// reads the paths of a package (one on each line, for example the last
// column of `unzip -l`) and prints the one notices file. It fails when the
// package holds none or more than one.

import { existsSync, readFileSync, statSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import {
  checkNoticesFile,
  INPUTS_LINE,
  inputsHash,
  isAndroidTarget,
  NOTICES_FILE,
} from "./third-party-notices.mjs";

/**
 * The one notices file among the paths of a package. Returns `{ path }`, or
 * `{ problem }` when the package holds none or more than one.
 */
export function pickNotices(paths) {
  const found = paths
    .map((line) => line.trim())
    .filter((path) => path === NOTICES_FILE || path.endsWith(`/${NOTICES_FILE}`));
  if (found.length !== 1) {
    return {
      problem: `the package does not hold exactly one ${NOTICES_FILE} (found ${found.length}${found.length > 0 ? `: ${found.join(", ")}` : ""})`,
    };
  }
  return { path: found[0] };
}

/**
 * Checks the notices file `notices` and the program `program` of a phone
 * build for `target`. Returns an error text, or undefined when both pass.
 */
export function checkPhoneNotices(notices, program, target, inputs = inputsHash()) {
  if (!existsSync(notices) || !statSync(notices).isFile()) {
    return `the package has no notices file (${notices})`;
  }
  if (statSync(notices).size === 0) return `the notices file ${notices} is empty`;
  const problem = checkNoticesFile(notices);
  if (problem !== undefined) return problem;
  const text = readFileSync(notices);
  const first = text.subarray(0, text.indexOf(10)).toString("utf8");
  if (!first.endsWith(`(Rust target ${target})`)) {
    return `the notices file is not the file of the target ${target}: its first line is "${first}"`;
  }
  const words = text.toString("utf8");
  const made = new RegExp(`^${INPUTS_LINE}([0-9a-f]{64})$`, "m").exec(words)?.[1];
  if (made === undefined) {
    return `the notices file has no line "${INPUTS_LINE}<SHA-256>": run pnpm notices -- --target ${target} again`;
  }
  if (made !== inputs) {
    return `the notices file is made from other inputs (${made}), not from the inputs of this tree (${inputs}: the lock files, the phone manifest, rust-toolchain.toml, package.json, scripts/notices/): run pnpm notices -- --target ${target} again`;
  }
  if (isAndroidTarget(target) && !/^Android libraries in the program: [1-9]\d*$/m.test(words)) {
    return "the notices file of an Android target lists no Android libraries";
  }
  if (!existsSync(program) || !statSync(program).isFile()) {
    return `the package has no program at ${program}`;
  }
  if (readFileSync(program).indexOf(text) < 0) {
    return `the program ${program} does not hold the text of the notices file, so the screen "This phone" cannot show it`;
  }
  return undefined;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const [notices, program, target] = process.argv.slice(2);
  if (notices === "--pick") {
    const picked = pickNotices(readFileSync(0, "utf8").split("\n"));
    if (picked.problem !== undefined) {
      console.error(`check-phone-notices: ${picked.problem}`);
      process.exitCode = 1;
    } else {
      console.log(picked.path);
    }
  } else if (target === undefined) {
    console.error("usage: check-phone-notices.mjs <notices file> <program> <Rust target>");
    process.exitCode = 2;
  } else {
    const problem = checkPhoneNotices(notices, program, target);
    if (problem === undefined) {
      const size = statSync(notices).size;
      console.log(
        `check-phone-notices: the notices of ${target} (${size} bytes) are in the package and in its program`,
      );
    } else {
      console.error(`check-phone-notices: ${problem}`);
      process.exitCode = 1;
    }
  }
}
