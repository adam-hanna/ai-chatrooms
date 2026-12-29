// Runs `tauri dev` on a free port, so that several worktrees can run the app at
// the same time. Usage: `pnpm dev:app [more tauri dev arguments]`.
//
// The script finds a free port from 1420 upward. It passes the port to Vite in
// AICHATROOMS_DEV_PORT, and to Tauri in a `--config` patch for `devUrl` and the
// `connect-src` of `devCsp`. Each debug build already has its own database in
// the `.dev-data/` directory of its worktree.

import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { createServer } from "node:net";

const FIRST_PORT = 1420;
const LAST_PORT = 1520;

// Vite listens on `localhost`, which is one address: 127.0.0.1 or ::1. A test on
// the wildcard address can succeed while Vite holds the port on one of them, so
// test both addresses.
function canListen(port, host) {
  return new Promise((resolve) => {
    const server = createServer();
    server.once("error", (error) => {
      // A host without IPv6 has no ::1. That address cannot be in use.
      resolve(error.code === "EADDRNOTAVAIL");
    });
    server.listen({ port, host, exclusive: true }, () => server.close(() => resolve(true)));
  });
}

async function isFree(port) {
  return (await canListen(port, "127.0.0.1")) && (await canListen(port, "::1"));
}

async function freePort() {
  for (let port = FIRST_PORT; port <= LAST_PORT; port += 1) {
    if (await isFree(port)) {
      return port;
    }
  }
  throw new Error(`no free port from ${FIRST_PORT} to ${LAST_PORT}`);
}

const port = await freePort();
const config = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url)));
const connectSrc = config.app.security.devCsp["connect-src"].replaceAll(
  `localhost:${FIRST_PORT}`,
  `localhost:${port}`,
);
const patch = {
  build: { devUrl: `http://localhost:${port}` },
  app: { security: { devCsp: { "connect-src": connectSrc } } },
};

console.log(`dev:app: the UI uses port ${port}`);
// The Tauri CLI starts with Node.js itself, not through `pnpm`: on Windows
// `pnpm` is a command script, which needs a shell, and a shell changes the
// quotes of the JSON argument.
const tauri = createRequire(import.meta.url).resolve("@tauri-apps/cli/tauri.js");
const child = spawn(
  process.execPath,
  [tauri, "dev", "--config", JSON.stringify(patch), ...process.argv.slice(2)],
  {
    stdio: "inherit",
    env: { ...process.env, AICHATROOMS_DEV_PORT: String(port) },
  },
);

for (const signal of ["SIGINT", "SIGTERM"]) {
  process.on(signal, () => child.kill(signal));
}
child.on("exit", (code, signal) => {
  process.exit(code ?? (signal === null ? 1 : 128));
});
