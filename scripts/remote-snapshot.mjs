// Writes src-tauri/remote/surface.snapshot.json again (docs/design-phone.md,
// section 7.5): `pnpm --dir <worktree> remote:snapshot [-- --compatible]`.
//
// The snapshot holds the protocol numbers, the rule of each command and event
// of the surface, and a hash of each binding type. The test
// `the_snapshot_matches_the_protocol` of src-tauri/tests/remote_surface.rs
// fails when the tree differs from it.
//
// - With `--compatible`: the change only adds a command, an event or an
//   optional field. The script writes the new snapshot with the same
//   protocol number.
// - With no flag: the script writes the snapshot only when PROTOCOL or
//   OLDEST_PROTOCOL in src-tauri/remote/src/wire.rs changed. Else it fails
//   and says what to do.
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
