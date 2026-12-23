// Runs the Rust tests. Usage: `pnpm test:rust [cargo test arguments]`.
//
// The script sets AICHATROOMS_NO_LOGIN_SHELL=1, so that no test runs the
// login shell of the user (docs/design.md, section 6). A script sets the
// variable, not the command line of package.json: the form `NAME=value
// command` does not work in the shell of Windows.

import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const result = spawnSync(
  "cargo",
  ["test", "--locked", "--manifest-path", "src-tauri/Cargo.toml", ...process.argv.slice(2)],
  {
    cwd: root,
    stdio: "inherit",
    env: { ...process.env, AICHATROOMS_NO_LOGIN_SHELL: "1" },
  },
);
if (result.error) {
  // For example, cargo is not on the PATH.
  console.error(`test:rust: cannot run cargo: ${result.error.message}`);
}
process.exit(result.status ?? 1);
