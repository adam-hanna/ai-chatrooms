// Writes src-tauri/remote/surface.snapshot.txt again (docs/design-phone.md,
// section 7.5): `pnpm --dir <worktree> remote:snapshot [-- --compatible]`.
//
// The snapshot has one entry on each line: the protocol numbers, the rule of
// each command and event of the surface, the arguments of each phone command
// (read from the signature of its #[tauri::command] function), a hash of each
// file of src/bindings/, and a sample of each frame and constant of the wire
// and of pairing. The test `the_snapshot_matches_the_protocol` of
// src-tauri/tests/remote_surface.rs fails when the tree differs from it, and
// its text names the command to run.
//
// - With `--compatible`: the change only adds (a command, an event, a binding
//   change, a new field of a frame, a constant, a new optional argument). The
//   test refuses a change that it marks as breaking: a removed or changed rule
//   of a phone command or event, a new required argument or a removed
//   argument of a phone command, a new frame variant, a removed or renamed
//   field, a changed constant.
// - With no flag: the script writes the snapshot only when PROTOCOL or
//   OLDEST_PROTOCOL in src-tauri/remote/src/wire.rs changed.
//
// The script first writes src/bindings/ (`pnpm bindings`), so that the hashes
// are those of the current Rust types. The test writes the file itself.

import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const compatible = process.argv.includes("--compatible");

function run(command, args, env = {}) {
  const result = spawnSync(command, args, {
    cwd: root,
    stdio: "inherit",
    env: { ...process.env, AICHATROOMS_NO_LOGIN_SHELL: "1", ...env },
  });
  if (result.error) {
    console.error(`remote:snapshot: cannot run ${command}: ${result.error.message}`);
  }
  if (result.status !== 0) {
    process.exit(result.status ?? 1);
  }
}

run("node", ["scripts/bindings.mjs"]);
run(
  "cargo",
  [
    "test",
    "--locked",
    "--manifest-path",
    "src-tauri/Cargo.toml",
    "--test",
    "remote_surface",
    "--",
    "--exact",
    "the_snapshot_matches_the_protocol",
    "--nocapture",
  ],
  { AICHATROOMS_REMOTE_SNAPSHOT: compatible ? "compatible" : "write" },
);
