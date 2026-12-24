// All checks, in the order that CI uses: `pnpm --dir <worktree> check`.
// CI runs `pnpm check:ci`, which is the same sequence with two stricter steps.
//
// 1. Generate. Write each generated file that is committed (src/bindings/).
//    Each later step then reads the current files. In CI (`--ci`), the step
//    also fails when the files differ from the commit.
// 2. Verify. Run each check on the result. A verification step must not
//    change the tree.
// 3. Guard. Fail when a verification step changed a file that git tracks or
//    sees, and name each such file. In CI, also fail when the tree is not
//    clean.
//
// Thus "check exits 0" means: this tree passes CI when you commit it.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { lstatSync, readFileSync, readlinkSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const ci = process.argv.includes("--ci");

const generate = ci ? ["bindings:check"] : ["bindings"];
const verify = ["typecheck", "lint", "test", "fmt:rust:check", "lint:rust", "test:rust"];

// No step may run the login shell of the user: the login-shell probe of the
// core refuses a probe that lacks a HOME or a ZDOTDIR of its own when this
// variable is 1 (docs/design.md, section 6). Each test build also has the
// feature no-login-shell (issue #139), so the variable is a second guard.
const env = { ...process.env, AICHATROOMS_NO_LOGIN_SHELL: "1" };

// The output limit of each git command. The default of spawnSync is 1 MiB,
// and a long list of paths can be larger.
const MAX_BUFFER = 1024 * 1024 * 1024;

function step(script) {
  console.log(`\n== check: ${script}`);
  // On Windows `pnpm` is a command script, which only a shell can start.
  // The arguments are fixed names of scripts, so a shell changes nothing.
  const result = spawnSync("pnpm", ["run", script], {
    cwd: root,
    stdio: "inherit",
    env,
    shell: process.platform === "win32",
  });
  if (result.error) {
    console.error(`check: cannot run pnpm: ${result.error.message}`);
  }
  if (result.status !== 0) {
    console.error(`\ncheck: the step "${script}" failed.`);
    process.exit(result.status ?? 1);
  }
}

function git(args) {
  const result = spawnSync("git", args, { cwd: root, encoding: "buffer", maxBuffer: MAX_BUFFER });
  if (result.error) {
    console.error(`check: cannot run git ${args.join(" ")}: ${result.error.message}`);
    process.exit(1);
  }
  if (result.status !== 0) {
    console.error(`check: git ${args.join(" ")} failed: ${result.stderr}`);
    process.exit(1);
  }
  return result.stdout;
}

/** The paths that a git command gives with `-z`. */
function gitPaths(args) {
  return git(args)
    .toString()
    .split("\0")
    .filter((path) => path.length > 0);
}

/**
 * A hash of one path as it is on disk: its kind, its mode and its content.
 * A symbolic link gives its target, also when the target is a directory. A
 * directory gives no content: git shows an untracked nested repository as one
 * path, and it cannot see the changes in it either.
 */
function pathFingerprint(path) {
  const full = `${root}${path}`;
  let stat;
  try {
    stat = lstatSync(full);
  } catch {
    return "missing";
  }
  const hash = createHash("sha256");
  hash.update(`${stat.mode}\0`);
  if (stat.isSymbolicLink()) {
    hash.update(`link\0${readlinkSync(full)}`);
  } else if (stat.isFile()) {
    hash.update(readFileSync(full));
  } else if (stat.isDirectory()) {
    hash.update("directory");
  } else {
    hash.update("other");
  }
  return hash.digest("hex");
}

/** Each path that differs from HEAD or that git does not track, with its hash. */
function treeState() {
  const paths = new Set([
    ...gitPaths(["diff", "HEAD", "--name-only", "--no-renames", "-z"]),
    ...gitPaths(["ls-files", "--others", "--exclude-standard", "-z"]),
  ]);
  return new Map([...paths].map((path) => [path, pathFingerprint(path)]));
}

/** The paths whose state differs between two results of `treeState`. */
function changedPaths(before, after) {
  const paths = new Set([...before.keys(), ...after.keys()]);
  return [...paths].filter((path) => before.get(path) !== after.get(path)).sort();
}

for (const script of generate) {
  step(script);
}

const before = treeState();
for (const script of verify) {
  step(script);
}

console.log("\n== check: the verification steps did not change the tree");
const changed = changedPaths(before, treeState());
if (changed.length > 0) {
  console.error("check: a verification step changed these files. A check must only read the tree.");
  for (const path of changed) {
    console.error(`  ${path}`);
  }
  process.exit(1);
}

if (ci) {
  console.log("\n== check: the tree is clean");
  const status = git(["status", "--porcelain", "--untracked-files=all"]).toString();
  if (status.trim() !== "") {
    console.error(`check: the tree is not clean after the checks:\n${status}`);
    process.exit(1);
  }
}

console.log("\ncheck: all checks passed.");
