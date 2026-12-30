// Runs the Rust tests. Usage: `pnpm test:rust [cargo test arguments]`.
//
// The script sets AICHATROOMS_NO_LOGIN_SHELL=1, so that no test runs the
// login shell of the user (docs/design.md, section 6). A script sets the
// variable, not the command line of package.json: the form `NAME=value
// command` does not work in the shell of Windows.

import { spawn, spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const args = process.argv.slice(2);
// The workspace has the core and the shared crate `aichatrooms-remote`
// (docs/design-phone.md, section 4.1). Test both, unless the arguments name
// a package (`-p`, `--package`). A name of a test (`--test <name>`) needs no
// change: cargo builds it in the package that has it.
const names = args.indexOf("--") === -1 ? args : args.slice(0, args.indexOf("--"));
const packages = names.some((arg) => arg.startsWith("-p") || arg.startsWith("--package"))
  ? []
  : ["--workspace"];
const keeper = process.platform === "win32" ? await keepShellRuntime() : null;
const result = spawnSync(
  "cargo",
  ["test", "--locked", "--manifest-path", "src-tauri/Cargo.toml", ...packages, ...args],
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
keeper?.stdin.end();
if (process.platform === "win32") {
  printSystemFacts();
}
process.exit(result.status ?? 1);

// Keeps one shell of Git for Windows alive during the whole run (issue #480;
// docs/windows.md, "Tests"). Many tests start and stop such a shell (a fake
// CLI). The first process of its runtime (msys-2.0.dll) fills a shared memory
// for all processes of the runtime, and the memory goes away with the last
// one. When a test ends the first process while it fills the memory, each
// shell that starts then waits 15 s, and can end with exit code 0xC0000005 and
// no output. With this shell the memory is full before the first test, so no
// test process fills it. The shell ends at the end of its stdin.
async function keepShellRuntime() {
  const shell = join(process.env.ProgramFiles || "C:\\Program Files", "Git", "bin", "sh.exe");
  const child = spawn(existsSync(shell) ? shell : "sh", ["-c", "echo ready; read -r line"], {
    stdio: ["pipe", "pipe", "ignore"],
    windowsHide: true,
  });
  const ready = await new Promise((resolve) => {
    // Longer than the 15 s of the runtime.
    const limit = setTimeout(() => resolve(false), 30_000);
    const end = (value) => {
      clearTimeout(limit);
      resolve(value);
    };
    child.stdout.once("data", () => end(true));
    child.once("exit", () => end(false));
    child.once("error", () => end(false));
  });
  if (!ready) {
    console.error(
      "test:rust: no shell of Git for Windows started; some tests can fail (issue #480)",
    );
  }
  // An error of the pipe after the end of the shell is not a fault of a test.
  child.stdin?.on("error", () => {});
  return child;
}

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
