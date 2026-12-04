// All checks, in the order that CI uses: `pnpm --dir <worktree> check`.
// CI runs `pnpm check:ci`, which is the same sequence with two stricter steps.
//
// 1. Generate. Write each generated file that is committed (src/bindings/).
//    Each later step then reads the current files. In CI (`--ci`), the step
//    also fails when the files differ from the commit.
// 2. Verify. Run each check on the result. A verification step must not
//    change the tree.
// 3. Guard. Fail when a verification step changed a file that git tracks or
//    sees. In CI, also fail when the tree is not clean.
//
// Thus "check exits 0" means: this tree passes CI when you commit it.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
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

function step(script) {
  console.log(`\n== check: ${script}`);
  const result = spawnSync("pnpm", ["run", script], { cwd: root, stdio: "inherit", env });
  if (result.error) {
    console.error(`check: cannot run pnpm: ${result.error.message}`);
  }
  if (result.status !== 0) {
    console.error(`\ncheck: the step "${script}" failed.`);
    process.exit(result.status ?? 1);
  }
}

function git(args) {
  const result = spawnSync("git", args, { cwd: root, encoding: "buffer" });
  if (result.status !== 0) {
    console.error(`check: git ${args.join(" ")} failed: ${result.stderr}`);
    process.exit(1);
  }
  return result.stdout;
}

/** A hash of each change that git sees: the diff to HEAD and each untracked file. */
function treeFingerprint() {
  const hash = createHash("sha256");
  hash.update(git(["diff", "HEAD", "--binary", "--no-ext-diff"]));
  const untracked = git(["ls-files", "--others", "--exclude-standard", "-z"])
    .toString()
    .split("\0")
    .filter((path) => path.length > 0)
    .sort();
  for (const path of untracked) {
    hash.update(path);
    hash.update(readFileSync(`${root}${path}`));
  }
  return hash.digest("hex");
}

for (const script of generate) {
  step(script);
}

const before = treeFingerprint();
for (const script of verify) {
  step(script);
}

console.log("\n== check: the verification steps did not change the tree");
if (treeFingerprint() !== before) {
  console.error("check: a verification step changed a file. A check must only read the tree.");
  console.error(git(["status", "--short"]).toString());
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
