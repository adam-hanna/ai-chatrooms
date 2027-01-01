// Writes src/bindings/ from the Rust types: `pnpm --dir <worktree> bindings`.
// With `--check`, it then fails when the files differ from the commit (CI).
//
// This script is the only way to write src/bindings/. It does not depend on the
// current directory or on variables in your shell:
//
// - It runs cargo in the root of the tree, so rustup reads rust-toolchain.toml.
// - It sets the ts-rs settings itself. A plain `cargo test` sets none of them,
//   so ts-rs writes into src-tauri/bindings/, which git ignores. A plain
//   `cargo test` thus never changes the committed files.
//
// The script exports the types of both crates of the workspace (`--workspace`):
// the core and the shared crate of remote access, `src-tauri/remote/`
// (docs/design-phone.md, section 4.1).
//
// cargo test writes the file of each type with `ts(export)`, but it does not
// remove the file of a type that no longer exists. Thus cargo writes into an
// empty temporary directory. When cargo succeeds, the script removes each `.ts`
// file of src/bindings/ and copies the new files in, so that the directory then
// holds exactly the current types. When cargo fails (for example a Rust compile
// error), src/bindings/ keeps its files.
//
// The script removes the temporary directory at each exit, also at Ctrl-C
// (issue #190). Ctrl-C sends SIGINT to cargo and to this script. The script
// has a handler, so it does not stop at once: cargo stops, `spawnSync`
// returns, and the script exits with the exit code of the signal. The `exit`
// handler then removes the directory.

import { spawnSync } from "node:child_process";
import { cpSync, mkdtempSync, readdirSync, rmSync } from "node:fs";
import { constants, tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const bindings = fileURLToPath(new URL("../src/bindings/", import.meta.url));
const check = process.argv.includes("--check");

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { cwd: root, stdio: "inherit", ...options });
  if (result.error) {
    // For example, cargo is not on the PATH.
    console.error(`bindings: cannot run ${command}: ${result.error.message}`);
  }
  if (result.status !== 0) {
    process.exit(result.status ?? 1);
  }
}

// An absolute path: ts-rs resolves a relative one against src-tauri/.
const staging = mkdtempSync(join(tmpdir(), "aichatrooms-bindings-"));
process.on("exit", () => rmSync(staging, { recursive: true, force: true }));
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
  process.on(signal, () => process.exit(128 + constants.signals[signal]));
}
const cargo = spawnSync(
  "cargo",
  [
    "test",
    "--locked",
    "--manifest-path",
    "src-tauri/Cargo.toml",
    "--workspace",
    "--lib",
    "export_bindings",
  ],
  {
    cwd: root,
    stdio: "inherit",
    env: {
      ...process.env,
      TS_RS_EXPORT_DIR: staging,
      // serde_json sends each Rust integer as a JSON number. The UI receives a
      // `number`, never a `bigint`.
      TS_RS_LARGE_INT: "number",
    },
  },
);
if (cargo.error) {
  // For example, cargo is not on the PATH.
  console.error(`bindings: cannot run cargo: ${cargo.error.message}`);
}
if (cargo.signal) {
  console.error(`bindings: cargo stopped (${cargo.signal}). src/bindings/ keeps its files.`);
  process.exit(128 + (constants.signals[cargo.signal] ?? 0));
}
if (cargo.status !== 0) {
  console.error("bindings: cargo failed. src/bindings/ keeps its files.");
  process.exit(cargo.status ?? 1);
}

for (const entry of readdirSync(bindings, { recursive: true })) {
  // The `.ts` file of each type, and the data file `RemoteSurface.json` of the
  // surface (docs/design-phone.md, section 4.3), which a test of the crate
  // `src-tauri/remote/` writes in the same run.
  if (String(entry).endsWith(".ts") || String(entry).endsWith(".json")) {
    rmSync(`${bindings}${entry}`);
  }
}
cpSync(staging, bindings, { recursive: true });

if (check) {
  const status = spawnSync(
    "git",
    ["status", "--porcelain", "--untracked-files=all", "--", "src/bindings"],
    { cwd: root, encoding: "utf8" },
  );
  if (status.status !== 0 || status.stdout.trim() !== "") {
    console.error(status.stdout);
    run("git", ["diff", "--", "src/bindings"]);
    console.error(
      "src/bindings/ differs from the Rust types. Run `pnpm --dir <worktree> bindings` and commit the result.",
    );
    process.exit(1);
  }
}
