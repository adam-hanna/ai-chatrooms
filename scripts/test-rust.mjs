// Runs the Rust tests. Usage: `pnpm test:rust [cargo test arguments]`.
//
// The script sets AICHATROOMS_NO_LOGIN_SHELL=1, so that no test runs the
// login shell of the user (docs/design.md, section 6). A script sets the
// variable, not the command line of package.json: the form `NAME=value
// command` does not work in the shell of Windows.

import { spawnSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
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
if (process.platform === "win32") {
  printSystemFacts();
}
process.exit(result.status ?? 1);

// On Windows some tests end early or check less: Windows has no signals, no
// login shell and no Unix paths (docs/windows.md, "Test status"). Such a
// test asks for a fact of the system by one of the names below, and cargo
// reports it as "ok". This prints the count of these places, so that a new
// one is visible in the log of the Windows job.
function printSystemFacts() {
  const names =
    /\b(UNIX_PROCESSES|UNIX_PATHS|HAS_LOGIN_SHELL|symlink_if_possible|posix_shell|posix_tool)\b/g;
  const counts = new Map();
  const visit = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) {
        // The platform files define the names.
        if (entry.name !== "platform" && entry.name !== "fixtures") visit(path);
      } else if (entry.name.endsWith(".rs") && entry.name !== "platform.rs") {
        for (const [, name] of readFileSync(path, "utf8").matchAll(names)) {
          counts.set(name, (counts.get(name) ?? 0) + 1);
        }
      }
    }
  };
  visit(join(root, "src-tauri", "src"));
  visit(join(root, "src-tauri", "tests"));
  const total = [...counts.values()].reduce((sum, count) => sum + count, 0);
  const parts = [...counts].sort().map(([name, count]) => `${name} ${count}`);
  console.log(
    `test:rust: ${total} places in the tests ask for a fact of the system (${parts.join(", ")}). ` +
      "On Windows such a test ends early or checks less (docs/windows.md).",
  );
}
