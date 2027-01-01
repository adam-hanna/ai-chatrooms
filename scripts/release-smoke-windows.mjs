// The smoke test of the Windows installer (docs/windows.md, "The release
// build"). The release workflow runs it on the installer that the user
// downloads. It is the Windows form of scripts/release-smoke.mjs.
//
// Usage: `pnpm release:smoke:windows --version <version> [--keep] [--on-this-machine] <path of the setup .exe>`.
// Windows only.
//
// The script is for the release runner. It runs only when `GITHUB_ACTIONS`
// or `CI` is `true`, or with `--on-this-machine`. The installer and the
// uninstaller change the per-user state of the app outside the temporary
// folder (the Tauri NSIS template): the entry in "Installed apps", the Start
// menu and desktop shortcuts, and the remembered install folder in
// `HKCU\Software\<manufacturer>\AI Chatrooms`. On a machine with a real
// install, the real copy thus loses its entry and its shortcuts, and the
// next install proposes the deleted temporary folder. The test app also uses
// the real webview data folder `%LOCALAPPDATA%\dev.aichatrooms.app\`. Do not
// run it on a machine where you use the app.
//
// The script:
//
// 1. Checks that the product version of the installer is <version>.
// 2. Installs the app silently (`/S`) into a new temporary folder (`/D=`).
//    The installer is a per-user NSIS installer: it needs no administrator
//    rights. With no `/R`, it does not start the app.
// 3. Checks that the folder has the uninstaller and exactly one other
//    program: the app. When the app has a product version, it must be
//    <version>.
// 4. Starts the app with a new temporary data directory
//    (AICHATROOMS_DATA_DIR), a throwaway HOME and no CLI: the override
//    variable of each CLI of the built-in catalog
//    (`AICHATROOMS_CLI_<EXECUTABLE NAME>`, the rule of `override_variable`
//    in src-tauri/src/cli_env/discover.rs) names a path that does not exist.
//    A configured path that does not exist is an error, not a fall-through
//    to the fallback folders, so the app finds no CLI and runs none.
// 5. Waits at most 90 s for the line "the core is ready" in
//    `<data>/logs/aichatrooms.log`. The pid of that line and of the line
//    "the core starts" must be the pid that the script started, and the
//    version of the start line must be <version>. The line "data directory"
//    must name the temporary data directory.
// 6. Lists the child processes of the app (the WebView2 processes, the
//    watchdog when it runs) with their creation times.
// 7. Closes the app window: `taskkill /PID <pid>` with no `/F` sends a
//    close message to the windows of that pid. A close of the main window
//    ends the app (`run_action` in src-tauri/src/lib.rs).
// 8. Waits at most 30 s, then checks that the app ended, that its log has
//    the line "the core stops", and that each child process ended.
// 9. Uninstalls the app silently, checks that the app is gone from the
//    install folder, and deletes the temporary folder.
//
// The script signals only the process that it started, through the handle
// that node holds (so the pid cannot name another process), and a child pid
// only while the process with that pid has the creation time that the script
// read. It never finds or stops a process by
// name. It starts no agent and no turn. An overall limit stops the script
// after 300 s.
//
// The webview of the app writes its data to the folder of the bundle ID in
// %LOCALAPPDATA%. AICHATROOMS_DATA_DIR and HOME do not change it.
//
// The script deletes the temporary folder when the test passes. With
// `--keep`, or when the test fails, it keeps the folder and prints its path.
// After a failure the app can stay installed in that folder: uninstall it in
// the settings of Windows ("Installed apps").

import { spawn, spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { checkNoticesFile, NOTICES_FILE } from "./third-party-notices.mjs";

const INSTALL_LIMIT_MS = 180_000;
const READY_LIMIT_MS = 90_000;
const STOP_LIMIT_MS = 30_000;
const OVERALL_LIMIT_MS = 300_000;
const POLL_MS = 250;
const LOG_FILE = join("logs", "aichatrooms.log");
const UNINSTALLER = "uninstall.exe";

const root = fileURLToPath(new URL("..", import.meta.url));

class SmokeFailure extends Error {}

function fail(message) {
  console.error(`release-smoke-windows: FAIL: ${message}`);
  process.exitCode = 1;
  throw new SmokeFailure(message);
}

function sleep(ms) {
  return new Promise((done) => setTimeout(done, ms));
}

function usage(message) {
  console.error(`release-smoke-windows: ${message}`);
  console.error(
    "usage: node scripts/release-smoke-windows.mjs --version <version> [--keep] [--on-this-machine] <setup .exe>",
  );
  process.exit(2);
}

function parseArgs(argv) {
  const options = { version: undefined, keep: false, onThisMachine: false, setup: undefined };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--") {
      // pnpm can pass the separator on.
    } else if (arg === "--version") {
      options.version = argv[i + 1];
      i += 1;
    } else if (arg === "--keep") {
      options.keep = true;
    } else if (arg === "--on-this-machine") {
      options.onThisMachine = true;
    } else if (arg.startsWith("--")) {
      usage(`unknown option ${arg}`);
    } else if (options.setup === undefined) {
      options.setup = arg;
    } else {
      usage("give one installer path only");
    }
  }
  if (options.version === undefined || options.version === "") {
    usage("give the expected version with --version");
  }
  if (options.setup === undefined) {
    usage("give the path of the installer");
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

// Runs a PowerShell command. The command gets each value through an
// environment variable (`$env:SMOKE_*`), never in its text, so no value
// needs quotes. The command text has no double quote.
function powershell(command, values = {}) {
  const result = spawnSync(
    "powershell.exe",
    [
      "-NoLogo",
      "-NoProfile",
      "-NonInteractive",
      "-Command",
      `$ErrorActionPreference = 'Stop'; ${command}`,
    ],
    { encoding: "utf8", timeout: 30_000, env: { ...process.env, ...values } },
  );
  if (result.error || result.status !== 0) {
    fail(
      `PowerShell failed (${result.error?.message ?? `status ${result.status}`}): ${result.stderr.trim()}`,
    );
  }
  return result.stdout.trim();
}

function productVersion(file) {
  return powershell("(Get-Item -LiteralPath $env:SMOKE_FILE).VersionInfo.ProductVersion", {
    SMOKE_FILE: file,
  });
}

// The creation time of a pid (Windows file time), or undefined when no
// process has this pid.
function creationOf(pid) {
  const out = powershell(
    "Get-CimInstance -ClassName Win32_Process -Filter ('ProcessId = ' + $env:SMOKE_PID) | ForEach-Object { $_.CreationDate.ToFileTimeUtc() }",
    { SMOKE_PID: String(pid) },
  );
  return out === "" ? undefined : out;
}

// The child processes of a pid: `{ pid, created }` for each.
function childrenOf(pid) {
  const out = powershell(
    "Get-CimInstance -ClassName Win32_Process -Filter ('ParentProcessId = ' + $env:SMOKE_PID) | ForEach-Object { '{0} {1}' -f $_.ProcessId, $_.CreationDate.ToFileTimeUtc() }",
    { SMOKE_PID: String(pid) },
  );
  return out
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line !== "")
    .map((line) => {
      const [child, created] = line.split(" ");
      return { pid: Number(child), created };
    });
}

// A child that still runs: the same pid with the same creation time.
function stillRuns(child) {
  return creationOf(child.pid) === child.created;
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

// The colour codes of a terminal (ESC [ ... letter). The log file has none
// (`with_ansi(false)` in src-tauri/src/logging.rs); the script removes them
// all the same.
const COLOUR_CODE = new RegExp(`${String.fromCharCode(27)}\\[[0-9;]*[A-Za-z]`, "g");

// The lines of the log with no colour codes and no carriage returns.
function logLines(log) {
  return log.replace(COLOUR_CODE, "").replace(/\r/g, "").split("\n");
}

// The first line of the log with this message. A line is
// `<time> <level> <target>: <message> <fields>`.
function lineOf(log, message) {
  return logLines(log).find(
    (line) => line.includes(`: ${message} `) || line.endsWith(`: ${message}`),
  );
}

// The value of a field on the first line with this message, or undefined.
// The default field format of tracing-subscriber writes a text field as a
// quoted string with Rust escapes (`version="0.1.0"`), a number and a
// field with `%` as they are (`pid=4242`, `data_dir=C:\x`). The script
// removes the quotes and the escapes.
function fieldOf(log, message, field) {
  const line = lineOf(log, message);
  if (line === undefined) {
    return undefined;
  }
  const rest = line.slice(line.indexOf(`: ${message}`) + message.length + 2);
  const match = new RegExp(`(?:^|\\s)${field}=("(?:[^"\\\\]|\\\\.)*"|\\S+)`).exec(rest);
  if (!match) {
    return undefined;
  }
  const value = match[1];
  return value.startsWith('"') ? value.slice(1, -1).replace(/\\(.)/g, "$1") : value;
}

// Prints the last 40 lines of the app log after each failure. The data
// directory is a temporary folder of the test, and the app found no CLI, so
// the log holds no private value.
function printLogTail(path) {
  let log;
  try {
    log = readLog(path);
  } catch (error) {
    console.error(`release-smoke-windows: cannot read the app log ${path}: ${error.message}`);
    return;
  }
  const lines = logLines(log).filter((line) => line !== "");
  if (lines.length === 0) {
    console.error(`release-smoke-windows: the app log ${path} is empty or missing`);
    return;
  }
  console.error("release-smoke-windows: the last lines of the app log:");
  for (const line of lines.slice(-40)) {
    console.error(`  ${line}`);
  }
}

// NSIS reads `/D=` only as the last argument, with no quotes. The script
// thus gives the command line as it is (windowsVerbatimArguments), and
// refuses a path that would need quotes.
function plainPath(path, what) {
  if (/[\s"]/.test(path)) {
    fail(`the path of ${what} has a space or a quote: ${path}`);
  }
  return path;
}

function runInstaller(file, args, what) {
  const result = spawnSync(file, args, {
    encoding: "utf8",
    timeout: INSTALL_LIMIT_MS,
    windowsVerbatimArguments: true,
  });
  if (result.error || result.status !== 0) {
    fail(`${what} failed (${result.error?.message ?? `status ${result.status}`})`);
  }
}

async function main() {
  if (process.platform !== "win32") {
    console.error("release-smoke-windows: this test runs on Windows only");
    process.exit(2);
  }
  const options = parseArgs(process.argv.slice(2));
  const inCi = process.env.GITHUB_ACTIONS === "true" || process.env.CI === "true";
  if (!inCi && !options.onThisMachine) {
    console.error(
      "release-smoke-windows: this test is for the release runner. It changes the per-user install entry, the shortcuts and the remembered install folder of the app (see the header of this script). To run it on this machine, add --on-this-machine.",
    );
    process.exit(2);
  }
  if (!existsSync(options.setup)) {
    console.error(`release-smoke-windows: no installer at ${options.setup}`);
    process.exit(2);
  }
  const setup = realpathSync.native(resolve(options.setup));
  // realpath: the folder in its long form, as the app logs it.
  const work = realpathSync.native(mkdtempSync(join(tmpdir(), "aichatrooms-smoke-")));
  const installDir = join(work, "install");
  const dataDir = join(work, "data");
  const home = join(work, "home");
  mkdirSync(dataDir);
  mkdirSync(home);
  const logPath = join(dataDir, LOG_FILE);
  console.log(`release-smoke-windows: installer ${setup}`);
  console.log(`release-smoke-windows: temporary folder ${work}`);

  let app;
  let children = [];
  let installed = false;
  let passed = false;

  // The clean-up after a failure: end the app that the script started (its
  // tree, by its pid, while node holds its handle), and each child that
  // still has the creation time that the script read.
  const cleanUp = () => {
    if (app && app.exitCode === null && app.signalCode === null) {
      console.error(`release-smoke-windows: end pid ${app.pid}`);
      // The handle of node: TerminateProcess on this process only. The
      // child loop below ends each child by its pid and creation time.
      app.kill();
    }
    for (const child of children) {
      try {
        if (stillRuns(child)) {
          console.error(`release-smoke-windows: end child pid ${child.pid}`);
          process.kill(child.pid);
        }
      } catch (error) {
        console.error(`release-smoke-windows: cannot end pid ${child.pid}: ${error.message}`);
      }
    }
  };

  const overall = setTimeout(() => {
    console.error(
      `release-smoke-windows: FAIL: the test took more than ${OVERALL_LIMIT_MS / 1000} s`,
    );
    cleanUp();
    printLogTail(logPath);
    console.error(`release-smoke-windows: the temporary folder stays at ${work}`);
    process.exit(1);
  }, OVERALL_LIMIT_MS);

  try {
    const setupVersion = productVersion(setup);
    if (setupVersion !== options.version) {
      fail(`the installer has the product version "${setupVersion}", not ${options.version}`);
    }
    console.log(`release-smoke-windows: the installer has the version ${setupVersion}`);

    runInstaller(
      plainPath(setup, "the installer"),
      ["/S", `/D=${plainPath(installDir, "the install folder")}`],
      "the silent install",
    );
    installed = true;
    const programs = readdirSync(installDir).filter((name) => /\.exe$/i.test(name));
    const appNames = programs.filter((name) => name.toLowerCase() !== UNINSTALLER);
    if (!programs.some((name) => name.toLowerCase() === UNINSTALLER) || appNames.length !== 1) {
      fail(`expected the app and ${UNINSTALLER} in ${installDir}, found: ${programs.join(", ")}`);
    }
    const exe = join(installDir, appNames[0]);
    console.log(`release-smoke-windows: installed ${exe}`);
    // The notices of the third-party code (#605): a resource next to the app.
    const noticesError = checkNoticesFile(join(installDir, NOTICES_FILE));
    if (noticesError !== undefined) {
      fail(noticesError);
    }
    console.log(`release-smoke-windows: the installed app has ${NOTICES_FILE}`);
    const exeVersion = productVersion(exe);
    if (exeVersion === "") {
      // The version of the app is then checked from its start line (below).
      console.log("release-smoke-windows: the app has no product version in its file");
    } else if (exeVersion !== options.version) {
      fail(`the installed app has the product version "${exeVersion}", not ${options.version}`);
    } else {
      console.log(`release-smoke-windows: the installed app has the version ${exeVersion}`);
    }

    // Windows ignores the case of a variable name: remove each spelling of
    // an AICHATROOMS_ variable of this process first.
    const env = Object.fromEntries(
      Object.entries(process.env).filter(([name]) => !/^AICHATROOMS_/i.test(name)),
    );
    env.AICHATROOMS_DATA_DIR = dataDir;
    env.AICHATROOMS_NO_LOGIN_SHELL = "1";
    env.HOME = home;
    // A path that does not exist: no CLI is found, and none runs.
    const missing = join(work, "no-cli");
    for (const variable of cliOverrideVariables()) {
      env[variable] = missing;
    }

    app = spawn(exe, [], { env, stdio: "ignore" });
    app.on("error", () => {});
    const pid = app.pid;
    if (pid === undefined) {
      fail(`the app did not start: ${exe}`);
    }
    console.log(`release-smoke-windows: started pid ${pid}`);

    const readyEnd = Date.now() + READY_LIMIT_MS;
    let log = "";
    let ready;
    while (Date.now() < readyEnd) {
      log = readLog(logPath);
      ready = fieldOf(log, "the core is ready", "pid");
      if (ready !== undefined || app.exitCode !== null) {
        break;
      }
      await sleep(POLL_MS);
    }
    if (ready === undefined) {
      if (app.exitCode !== null) {
        fail(`the app ended with the exit code ${app.exitCode} before it was ready`);
      }
      fail(`no line "the core is ready" in ${READY_LIMIT_MS / 1000} s`);
    }
    console.log(`release-smoke-windows: the core is ready, pid ${ready}`);

    const started = fieldOf(log, "the core starts", "pid");
    if (ready !== String(pid) || started !== String(pid)) {
      fail(`the start line has pid ${started} and the ready line pid ${ready}, not ${pid}`);
    }
    const coreVersion = fieldOf(log, "the core starts", "version");
    if (coreVersion !== options.version) {
      fail(`the core has the version ${JSON.stringify(coreVersion)}, not "${options.version}"`);
    }
    console.log(`release-smoke-windows: the core has the version ${coreVersion}`);
    // The variable reached the app: the line "data directory" names it.
    const loggedDir = fieldOf(log, "data directory", "data_dir");
    if (loggedDir !== dataDir) {
      fail(
        `the line 'data directory' names ${JSON.stringify(loggedDir)}, not the temporary data directory`,
      );
    }

    children = childrenOf(pid);
    console.log(
      `release-smoke-windows: child processes: ${children.length === 0 ? "none" : children.map((child) => child.pid).join(", ")}`,
    );

    const exited = new Promise((done) => {
      if (app.exitCode !== null) {
        done();
      } else {
        app.on("exit", () => done());
      }
    });
    // A close message to the windows of the pid. With no /F, taskkill does
    // not end the process itself.
    const close = spawnSync("taskkill", ["/PID", String(pid)], {
      encoding: "utf8",
      timeout: 10_000,
    });
    if (close.error || close.status !== 0) {
      fail(`taskkill /PID ${pid} failed: ${close.error?.message ?? close.stderr.trim()}`);
    }
    console.log(`release-smoke-windows: sent a close message to pid ${pid}`);

    // The timer is cleared after the race, so that node does not wait for
    // it after the end of the test.
    let stopTimer;
    const stopped = await Promise.race([
      exited.then(() => true),
      new Promise((done) => {
        stopTimer = setTimeout(() => done(false), STOP_LIMIT_MS);
      }),
    ]);
    clearTimeout(stopTimer);
    if (!stopped) {
      fail(`pid ${pid} still runs ${STOP_LIMIT_MS / 1000} s after the close message`);
    }
    console.log(`release-smoke-windows: the app ended with the exit code ${app.exitCode}`);
    const stopEnd = Date.now() + STOP_LIMIT_MS;
    let left = children.filter(stillRuns);
    while (left.length > 0 && Date.now() < stopEnd) {
      await sleep(POLL_MS * 4);
      left = left.filter(stillRuns);
    }
    if (left.length > 0) {
      fail(
        `these child pids still run after the app ended: ${left.map((child) => child.pid).join(", ")}`,
      );
    }
    if (lineOf(readLog(logPath), "the core stops") === undefined) {
      fail("the log has no line 'the core stops': the app did not end through its shutdown");
    }
    console.log("release-smoke-windows: the app and its child processes stopped");

    // `_?=` makes the uninstaller run in place and wait. It must be the
    // last argument, with no quotes.
    runInstaller(join(installDir, UNINSTALLER), ["/S", `_?=${installDir}`], "the silent uninstall");
    // With `_?=`, the uninstaller cannot delete itself; the app must be gone.
    if (existsSync(exe)) {
      fail(`the silent uninstall returned 0, but ${exe} is still there`);
    }
    installed = false;
    console.log("release-smoke-windows: uninstalled");
    passed = true;
  } catch (error) {
    if (!(error instanceof SmokeFailure)) {
      console.error(`release-smoke-windows: FAIL: ${error.stack ?? error}`);
      process.exitCode = 1;
    }
    cleanUp();
    printLogTail(logPath);
  } finally {
    clearTimeout(overall);
  }

  if (passed && !options.keep) {
    try {
      rmSync(work, { recursive: true, force: true, maxRetries: 5 });
    } catch (error) {
      console.log(`release-smoke-windows: cannot delete ${work}: ${error.message}`);
    }
    console.log("release-smoke-windows: PASS");
  } else {
    if (passed) {
      console.log("release-smoke-windows: PASS");
    }
    if (installed) {
      console.log(
        `release-smoke-windows: the app can still be installed in ${installDir}: uninstall it in the settings of Windows`,
      );
    }
    console.log(`release-smoke-windows: the temporary folder stays at ${work}`);
  }
}

await main();
