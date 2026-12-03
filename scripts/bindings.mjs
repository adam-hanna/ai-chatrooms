// Writes src/bindings/ again from the Rust types: `pnpm bindings`.
//
// `cargo test` writes the file of each type with `ts(export)`, but it does not
// remove the file of a type that no longer exists. This script removes each
// `.ts` file first, so that the directory then holds exactly the current types.
// CI does the same and fails when the result differs from the commit.

import { spawnSync } from "node:child_process";
import { readdirSync, rmSync } from "node:fs";

const dir = new URL("../src/bindings/", import.meta.url);
for (const name of readdirSync(dir)) {
  if (name.endsWith(".ts")) {
    rmSync(new URL(name, dir));
  }
}

// Run from the worktree root, so that cargo reads .cargo/config.toml (the
// export directory) and rust-toolchain.toml.
const result = spawnSync(
  "cargo",
  ["test", "--locked", "--manifest-path", "src-tauri/Cargo.toml", "--lib", "export_bindings"],
  { cwd: new URL("..", import.meta.url), stdio: "inherit" },
);
process.exit(result.status ?? 1);
