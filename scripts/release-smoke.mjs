// The smoke test of a release build (docs/design-m4.md, section 11.3).
//
// Usage: `pnpm release:smoke [--isolated] [--keep] [<path of the .app>]`.
// With no path, the script uses the bundle of `pnpm release:mac`.
//
// The script starts the app as Finder does: through LaunchServices, with no
// shell environment (`env -i open -n`). The app gets one variable: a new
// temporary data directory (AICHATROOMS_DATA_DIR). It never uses the real data
// directory. Then the script:
//
// 0. Checks the notices file of the third-party code in the resources of the
//    bundle (#605, scripts/third-party-notices.mjs).
// 1. Waits at most 60 s for the line "the core is ready" in
//    `<tmp>/logs/aichatrooms.log`. The line ends with `pid=<n>`.
// 2. Checks that the "data directory" line names the temporary directory, and
//    that the pid runs the executable of this bundle.
// 3. Lists the child processes of the app (`pgrep -P <pid>`: the watchdog).
// 4. Sends SIGTERM to the app pid. The app handles it as a quit.
// 5. Waits at most 20 s, then checks that the app pid and each child pid are
//    gone.
//
// The script signals only a pid that it read from the log of its own data
// directory, and only while that pid runs the executable of this bundle. It
// never finds or stops a process by name. It starts no agent and no turn. An
// overall limit stops the script after 120 s.
//
// The app still runs the login-shell probe and the no-turn checks of each CLI
// that it finds, as it does for a user. On a developer machine, add
// `--isolated`. The app then gets a throwaway HOME, the probe is off
// (AICHATROOMS_NO_LOGIN_SHELL=1), and the override variable of each CLI of
// the built-in catalog (`AICHATROOMS_CLI_<EXECUTABLE NAME>`, the rule of
// `override_variable` in src-tauri/src/cli_env/discover.rs) names a path that
// does not exist. A configured path that does not exist is an error, not a
// fall-through to the fallback folders, so the app finds no CLI and runs none.
//
// The webview of the app still writes its data to the WebKit and Caches
// folders of the bundle ID in ~/Library. AICHATROOMS_DATA_DIR and HOME do not
// change them.
//
// The script deletes the temporary directory when the test passes. With
// `--keep`, or when the test fails, it keeps the directory and prints its path.

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { checkNoticesFile, NOTICES_FILE } from "./third-party-notices.mjs";

const READY_LIMIT_MS = 60_000;
const STOP_LIMIT_MS = 20_000;
const OVERALL_LIMIT_MS = 120_000;
const POLL_MS = 250;
const LOG_FILE = join("logs", "aichatrooms.log");

const root = fileURLToPath(new URL("..", import.meta.url));

function fail(message) {
  console.error(`release-smoke: FAIL: ${message}`);
  process.exitCode = 1;
  throw new SmokeFailure(message);
}

class SmokeFailure extends Error {}

function sleep(ms) {
  return new Promise((done) => setTimeout(done, ms));
}

function parseArgs(argv) {
  const options = { isolated: false, keep: false, app: undefined };
  for (const arg of argv) {
    if (arg === "--") {
      // pnpm can pass the separator on.
    } else if (arg === "--isolated") {
      options.isolated = true;
    } else if (arg === "--keep") {
      options.keep = true;
    } else if (arg.startsWith("--")) {
      console.error(`release-smoke: unknown option ${arg}`);
      process.exit(2);
    } else if (options.app === undefined) {
      options.app = arg;
    } else {
      console.error("release-smoke: give one app path only");
      process.exit(2);
    }
  }
  return options;
}

// The override variable of each CLI of the built-in catalog, as
// `override_variable` in src-tauri/src/cli_env/discover.rs makes it.
function cliOverrideVariables() {
  const catalog = JSON.parse(readFileSync(join(root, "src-tauri", "providers.json"), "utf8"));
  const names = Object.values(catalog.providers).map((provider) => provider.executableName);
  if (names.length === 0 || names.some((name) => typeof name !== "string" || name === "")) {
    fail("src-tauri/providers.json has no executable name for a provider");
  }
  return names.map((name) => `AICHATROOMS_CLI_${name.replace(/[^A-Za-z0-9]/g, "_").toUpperCase()}`);
}

function defaultApp() {
  const config = JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"));
  return join(
    root,
    "src-tauri",
    "target",
    "aarch64-apple-darwin",
    "release",
    "bundle",
    "macos",
    `${config.productName}.app`,
  );
}

// Tells if a process with this pid exists. EPERM: it exists, but belongs to
// another user.
function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === "EPERM";
  }
}

// The command line of a pid, or undefined when the pid does not exist.
function commandOf(pid) {
  const result = spawnSync("/bin/ps", ["-o", "command=", "-p", String(pid)], {
    encoding: "utf8",
    timeout: 5_000,
  });
  if (result.status !== 0) {
    return undefined;
  }
  const command = result.stdout.trim();
  return command === "" ? undefined : command;
}

// Tells if the pid runs an executable of this bundle (the app or its
// watchdog). This is the identity check before each signal.
function runsBundle(pid, macosDir) {
  const command = commandOf(pid);
  return command?.startsWith(`${macosDir}/`) ?? false;
}

function childrenOf(pid) {
  const result = spawnSync("/usr/bin/pgrep", ["-P", String(pid)], {
    encoding: "utf8",
    timeout: 5_000,
  });
  // pgrep exits with 1 when it finds no process.
  if (result.status !== 0 && result.status !== 1) {
    fail(`pgrep -P ${pid} failed (status ${result.status})`);
  }
  return result.stdout
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "")
    .map(Number);
}

function readLog(path) {
  try {
    return readFileSync(path, "utf8");
  } catch (error) {
    if (error.code === "ENOENT") {
      return "";
    }
    throw error;
  }
}

function pidOf(log, message) {
  const pattern = new RegExp(`${message}\\b.*\\bpid=(\\d+)\\s*$`, "m");
  const match = pattern.exec(log);
  return match ? Number(match[1]) : undefined;
}

async function waitUntilGone(pids, limitMs) {
  const end = Date.now() + limitMs;
  while (Date.now() < end) {
    if (pids.every((pid) => !alive(pid))) {
      return [];
    }
    await sleep(POLL_MS);
  }
  return pids.filter(alive);
}

// The clean-up after a failure: SIGKILL to each pid that still runs an
// executable of this bundle. A pid that the OS gave to another program is
// left alone.
function killLeft(pids, macosDir) {
  for (const pid of pids) {
    if (alive(pid) && runsBundle(pid, macosDir)) {
      console.error(`release-smoke: send SIGKILL to pid ${pid}`);
      try {
        process.kill(pid, "SIGKILL");
      } catch (error) {
        console.error(`release-smoke: cannot stop pid ${pid}: ${error.message}`);
      }
    }
  }
}

function printLogTail(log) {
  const lines = log.split("\n").filter((line) => line !== "");
  console.error("release-smoke: the last lines of the app log:");
  for (const line of lines.slice(-40)) {
    console.error(`  ${line}`);
  }
}

async function main() {
  if (process.platform !== "darwin") {
    console.error("release-smoke: this test runs on macOS only");
    process.exit(2);
  }
  const options = parseArgs(process.argv.slice(2));
  const appArg = options.app ?? defaultApp();
  if (!existsSync(appArg)) {
    console.error(`release-smoke: no app at ${appArg}. Run \`pnpm release:mac\` first.`);
    process.exit(2);
  }
  const app = realpathSync(resolve(appArg));
  const macosDir = join(app, "Contents", "MacOS");
  const noticesError = checkNoticesFile(join(app, "Contents", "Resources", NOTICES_FILE));
  if (noticesError !== undefined) {
    console.error(`release-smoke: FAIL: ${noticesError}`);
    process.exit(1);
  }
  console.log(`release-smoke: the app has ${NOTICES_FILE}`);

  // realpath: the app logs the path that it gets, and /var is a link to
  // /private/var on macOS.
  const dataDir = realpathSync(mkdtempSync(join(tmpdir(), "aichatrooms-smoke-")));
  const logPath = join(dataDir, LOG_FILE);
  console.log(`release-smoke: app ${app}`);
  console.log(`release-smoke: temporary data directory ${dataDir}`);

  const env = [`AICHATROOMS_DATA_DIR=${dataDir}`];
  if (options.isolated) {
    const home = join(dataDir, "home");
    mkdirSync(home);
    env.push(`HOME=${home}`, "AICHATROOMS_NO_LOGIN_SHELL=1");
    // A path that does not exist: no CLI is found, and none runs.
    const missing = join(dataDir, "no-cli");
    for (const variable of cliOverrideVariables()) {
      env.push(`${variable}=${missing}`);
    }
  }

  let pids = [];
  let passed = false;
  const overall = setTimeout(() => {
    console.error(`release-smoke: FAIL: the test took more than ${OVERALL_LIMIT_MS / 1000} s`);
    killLeft(pids, macosDir);
    console.error(`release-smoke: the data directory stays at ${dataDir}`);
    process.exit(1);
  }, OVERALL_LIMIT_MS);

  try {
    // As a Finder start: no variable of this shell reaches the app.
    const open = spawnSync(
      "/usr/bin/env",
      ["-i", "/usr/bin/open", "-n", ...env.flatMap((value) => ["--env", value]), app],
      { encoding: "utf8", timeout: 15_000 },
    );
    if (open.error || open.status !== 0) {
      fail(`open failed: ${open.error?.message ?? open.stderr.trim()}`);
    }

    const readyEnd = Date.now() + READY_LIMIT_MS;
    let log = "";
    let pid;
    while (Date.now() < readyEnd) {
      log = readLog(logPath);
      pid = pidOf(log, "the core is ready");
      if (pid !== undefined) {
        break;
      }
      await sleep(POLL_MS);
    }
    if (pid === undefined) {
      // The pid of the start line, for the clean-up only.
      const started = pidOf(log, "the core starts");
      if (started !== undefined) {
        pids = [started];
      }
      if (log !== "") {
        printLogTail(log);
      } else {
        console.error(`release-smoke: no log file at ${logPath}`);
      }
      fail(`no line "the core is ready" in ${READY_LIMIT_MS / 1000} s`);
    }
    pids = [pid];
    console.log(`release-smoke: the core is ready, pid ${pid}`);

    const started = pidOf(log, "the core starts");
    if (started !== pid) {
      fail(`the start line has pid ${started}, the ready line has pid ${pid}`);
    }
    // The variable reached the app: the line "data directory" names it.
    const lines = log.split("\n");
    if (!lines.some((line) => /\bdata directory\b/.test(line) && line.includes(dataDir))) {
      printLogTail(log);
      fail("the line 'data directory' does not name the temporary data directory");
    }
    if (!runsBundle(pid, macosDir)) {
      // Do not signal: the pid does not run this bundle.
      pids = [];
      fail(`pid ${pid} does not run an executable of ${app}`);
    }

    const children = childrenOf(pid);
    pids = [pid, ...children];
    console.log(
      `release-smoke: child processes: ${children.length === 0 ? "none" : children.join(", ")}`,
    );

    process.kill(pid, "SIGTERM");
    console.log(`release-smoke: sent SIGTERM to pid ${pid}`);
    const left = await waitUntilGone(pids, STOP_LIMIT_MS);
    if (left.length > 0) {
      printLogTail(readLog(logPath));
      fail(`these pids still run ${STOP_LIMIT_MS / 1000} s after SIGTERM: ${left.join(", ")}`);
    }
    console.log("release-smoke: the app and its child processes stopped");
    passed = true;
  } catch (error) {
    if (!(error instanceof SmokeFailure)) {
      console.error(`release-smoke: FAIL: ${error.stack ?? error}`);
      process.exitCode = 1;
    }
    killLeft(pids, macosDir);
  } finally {
    clearTimeout(overall);
  }

  if (passed && !options.keep) {
    rmSync(dataDir, { recursive: true, force: true });
    console.log("release-smoke: PASS");
  } else {
    if (passed) {
      console.log("release-smoke: PASS");
    }
    console.log(`release-smoke: the data directory stays at ${dataDir}`);
  }
}

await main();
