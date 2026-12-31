// The check of the licence notices in a package of the phone app (#611).
// mobile/scripts/check-apk.sh and check-ipa.sh run it on the files that they
// take out of the .apk and the .ipa:
//
//   node scripts/check-phone-notices.mjs <notices file> <program> <Rust target>
//
// It fails when the notices file is missing or empty, when it is not a file
// of scripts/third-party-notices.mjs with crates and npm packages
// (`checkNoticesFile`), when it is the file of another target, or when the
// program does not hold its whole text: the screen "This phone" shows the
// text that the build put in the program (mobile/src-tauri/src/licences.rs).

import { existsSync, readFileSync, statSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { checkNoticesFile } from "./third-party-notices.mjs";

/**
 * Checks the notices file `notices` and the program `program` of a phone
 * build for `target`. Returns an error text, or undefined when both pass.
 */
export function checkPhoneNotices(notices, program, target) {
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
  if (target === undefined) {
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
