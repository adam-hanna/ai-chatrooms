// TEMPORARY (issue #480). The cold-start loop, with the keeper of
// scripts/test-rust.mjs or without it ("control"). All else is the same.
import { spawn, spawnSync } from "node:child_process";

const args = ["--test", "win480_probe", "--", "--nocapture"];
const [program, first] = process.argv[2].startsWith("keeper")
  ? ["node", ["scripts/test-rust.mjs"]]
  : ["cargo", ["test", "--locked", "--manifest-path", "src-tauri/Cargo.toml"]];
for (const burn of ["0", "4"]) {
  console.log(`--- ${process.argv[2]} burn ${burn}`);
  const child = spawn(program, [...first, ...args], {
    stdio: "inherit",
    env: {
      ...process.env,
      W480_MODE: "cold",
      W480_SECONDS: "1200",
      W480_KILLERS: "1",
      W480_BURN: burn,
    },
  });
  const timer = setInterval(() => {
    const { stdout } = spawnSync("tasklist", ["/m", "msys-2.0.dll"], { encoding: "utf8" });
    console.log(
      `msys processes now: ${stdout.split("\n").filter((line) => /msys-2/.test(line)).length}`,
    );
  }, 120_000);
  await new Promise((resolve) => child.once("exit", resolve));
  clearInterval(timer);
}
