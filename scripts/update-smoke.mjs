// The update smoke test (docs/design-updater.md, section 12.3, issue U8).
//
// Usage:
//   node scripts/update-smoke.mjs build --work <folder>
//   node scripts/update-smoke.mjs run --work <folder> [--deb] [--keep] [--on-this-machine]
//
// The workflow .github/workflows/update-smoke.yml runs both on macOS (Apple
// silicon), Windows (x64) and Linux (x64).
//
// `build` makes a throwaway update key, then builds the app two times as
// debug builds: version 0.0.1 and version 0.0.2. `--config` gives each build
// the public key of the throwaway key (`plugins.updater`), the version, and
// the identifier `dev.aichatrooms.update-smoke`, so that the test app shares
// no webview data and no system record with a real copy of the app. The
// binary takes its version from `src-tauri/Cargo.toml` (`CARGO_PKG_VERSION`,
// the version of the store and of the log line "the core starts"), and
// `--config` cannot change it. So the script changes the version line of
// `src-tauri/Cargo.toml` and of `src-tauri/Cargo.lock` for each build, and
// writes the two files back as they were at the end, also after a failure,
// Control-C or a lost terminal. After a SIGKILL they stay at a test version:
// the next `build` then refuses to run until the version lines equal HEAD.
// The two builds share one cargo target folder. Then the script signs the
// update files with `tauri signer sign`, and deletes the private keys. The
// keys have no password (`signer generate` takes a password only on its
// command line, where other accounts can see it): they are only in a folder
// that only this account can open. The script never prints a key. The update
// files:
//
// - macOS: the `.app` in a `.tar.gz`, made as the release makes it.
// - Windows: the NSIS installer.
// - Linux: the AppImage (and, for 0.0.1, the Debian package). The tools that
//   make an AppImage are the checked tools of scripts/release-linux.mjs (the
//   script reads their paths, URLs and SHA-256 from that file).
//
// `run` installs 0.0.1 as a user installs it, in a place that the rule of
// src-tauri/src/update/place.rs accepts:
//
// - macOS: the `.app` from the update file of 0.0.1, in a new temporary folder
//   (with no link in its path), started through LaunchServices as Finder
//   starts it (`env -i open -n`).
// - Windows: the NSIS installer, silently, in its default per-user folder
//   (`%LOCALAPPDATA%\<product name>`, given with `/D=`). The test build
//   shares the registry keys and the shortcuts of the installer with a real
//   install (same product name, same publisher). So the script refuses to
//   run when that folder, one of the two registry keys, or a folder of the
//   test identifier in %APPDATA% or %LOCALAPPDATA% exists. It uninstalls
//   with `/DELETEAPPDATA` (which removes the keys and those folders) and
//   checks the keys again. It runs only on a CI runner or with
//   `--on-this-machine`. In an elevated process the new version gets no
//   variable of the test and opens `.dev-data/` of the tree that built it,
//   so the script refuses a `--work` folder that another checkout built.
// - Linux: the AppImage, in a new temporary folder, started with its FUSE
//   mount on a virtual screen (Xvfb).
//
// A local HTTP server on 127.0.0.1 gives `latest.json` and the update files.
// Each start of the app gets a new temporary data directory
// (AICHATROOMS_DATA_DIR), a throwaway HOME, no login shell and no CLI (the
// override variable of each CLI names a path that does not exist), the
// endpoint of the local server (AICHATROOMS_UPDATE_ENDPOINT, a loopback
// address: only a debug build accepts it), and AICHATROOMS_UPDATE_NOW=1 (a
// debug build then downloads and installs an offer with no click). On macOS
// the app also gets CFFIXED_USER_HOME (the throwaway home). macOS and WebKit
// can still write files of the test identifier in `~/Library` (Caches,
// WebKit, HTTPStorages, Preferences, Saved Application State, Application
// Support): the script refuses to run when one of them is there, and at the
// end removes exactly those of the test identifier that the run made. Four
// cases, in this order:
//
// 1. `older`: `latest.json` offers 0.0.0, with a true signature for 0.0.0.
//    The app asks for `latest.json`, downloads nothing, and runs on as 0.0.1.
// 2. `badsig`: `latest.json` offers 0.0.2 with a signature of another key. The
//    download fails with a signature error, and 0.0.1 runs on, unchanged.
// 3. `update`: `latest.json` offers 0.0.2 with a true signature. The app
//    downloads it, checks the signature with the key that is built into
//    0.0.1, stops its core and its watchdog, installs, ends by itself, and the
//    new version starts by itself. The script only watches. Then it checks
//    each point of section 12.3: the log of the new start has "the core
//    starts" with version 0.0.2 and "the core is ready" with the same pid;
//    the process and the watchdog of 0.0.1 are gone; the data directory is
//    the same folder; the database copy for 0.0.2 exists (section 8); and
//    `update.json` is gone after the complete start (section 7.4). Then 0.0.2
//    makes its own first check (10 s after its start), finds no newer
//    version, downloads nothing and still runs. The script stops 0.0.2 and
//    reads the database and the copy.
// 4. `quit`: 0.0.1 again, in a new data directory. At the line "the core
//    stops for the install" the script sends a request to end: SIGTERM on
//    macOS and Linux (the signal path of the hold, not the Quit menu, a quit
//    Apple event or a close of the window), and on Windows the close request
//    (taskkill with no /F). The app must hold the exit back (section 7.2),
//    the hold must come before the end of the install, and the app must
//    finish the install and start 0.0.2 by itself from the same place; on
//    Linux the AppImage file must be at its path. On Windows the app ends a
//    few milliseconds after that line (section 6.2), and a held window close
//    writes no log line: the script says "NOT PROVEN" or "NOT TESTED" and
//    checks only the install and the restart.
//
// A part that the run did not test or cannot prove is a "NOT TESTED" or
// "NOT PROVEN" line, not a check. The last line gives the count of the
// checks and of these parts, and lists the parts (in CI also as notices).
//
// With `--deb` (Linux, only on a CI runner, needs sudo with no password): a
// fifth case installs the Debian package of 0.0.1, checks that it sees the
// offer of 0.0.2 with the action `OpenPage { reason: DebPackage }` and
// downloads nothing (section 6), and removes the package.
//
// The script stops only processes that it started: the app that it started
// and the processes of that app (the watchdog, and the new version that the
// update starts), each found from the log of its own temporary data directory
// or as a child of such a process, and only while the pid still has the start
// time that the script read. It never finds or stops a process by name. It
// always ends: the server, each process that still runs, Xvfb, the install
// (Windows: the uninstaller; Linux: the Debian package), and the temporary
// folders (with `--keep`, the temporary folders stay). After a failure it
// prints the last lines of the app log; the log holds no key and no value of
// the environment of this script.

import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  closeSync,
  copyFileSync,
  createReadStream,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { homedir, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const OLD = "0.0.1";
const NEW = "0.0.2";
const OLDER = "0.0.0";
const IDENTIFIER = "dev.aichatrooms.update-smoke";
// The endpoint of section 3. A debug build never asks it: with no valid
// AICHATROOMS_UPDATE_ENDPOINT it sends no request.
const RELEASE_ENDPOINT =
  "https://github.com/adam-hanna/ai-chatrooms/releases/latest/download/latest.json";
const LOG_FILE = join("logs", "aichatrooms.log");
const DATABASE = "ai-chatrooms.db";
const RECORD_FILE = "update.json";

const READY_LIMIT_MS = 120_000;
const CHECK_LIMIT_MS = 120_000;
const UPDATE_LIMIT_MS = 300_000;
const STOP_LIMIT_MS = 30_000;
const SHORT_LIMIT_MS = 15_000;
// Under the limit of the step in update-smoke.yml (20 minutes), so that a
// hang ends here, with the log tail and the clean-up.
export const RUN_LIMIT_MS = 17 * 60_000;
// After the new start: the first check of 0.0.2 comes 10 s after its ready
// line (section 5.1), then the script watches it some seconds more.
const AFTER_CHECK_MS = 5_000;
const POLL_MS = 250;
const FAST_POLL_MS = 25;

const root = fileURLToPath(new URL("..", import.meta.url));
const tauriCli = join(root, "node_modules", "@tauri-apps", "cli", "tauri.js");
const CARGO_TOML = join(root, "src-tauri", "Cargo.toml");
const CARGO_LOCK = join(root, "src-tauri", "Cargo.lock");
const PRODUCT = JSON.parse(
  readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"),
).productName;

class SmokeFailure extends Error {}

function say(message) {
  console.log(`update-smoke: ${message}`);
}

function fail(message) {
  console.error(`update-smoke: FAIL: ${message}`);
  process.exitCode = 1;
  throw new SmokeFailure(message);
}

function sleep(ms) {
  return new Promise((done) => setTimeout(done, ms));
}

// Waits until `test` gives a value that is not undefined, at most `limitMs`.
async function until(test, limitMs, pollMs = POLL_MS) {
  const end = Date.now() + limitMs;
  for (;;) {
    const value = test();
    if (value !== undefined || Date.now() >= end) {
      return value;
    }
    await sleep(pollMs);
  }
}

function usage(message) {
  console.error(`update-smoke: ${message}`);
  console.error(
    "usage: node scripts/update-smoke.mjs build --work <folder>\n" +
      "       node scripts/update-smoke.mjs run --work <folder> [--deb] [--keep] [--on-this-machine]",
  );
  process.exit(2);
}

function parseArgs(argv) {
  const options = { command: argv[0], work: undefined, deb: false, keep: false, here: false };
  if (options.command !== "build" && options.command !== "run") {
    usage("give the command build or run");
  }
  for (let i = 1; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--") {
      // pnpm can pass the separator on.
    } else if (arg === "--work") {
      options.work = argv[i + 1];
      i += 1;
    } else if (arg === "--deb") {
      options.deb = true;
    } else if (arg === "--keep") {
      options.keep = true;
    } else if (arg === "--on-this-machine") {
      options.here = true;
    } else {
      usage(`unknown argument ${arg}`);
    }
  }
  if (!options.work) {
    usage("give the work folder with --work");
  }
  options.work = resolve(options.work);
  return options;
}

// The system of this machine: the key of `latest.json` (section 6) and the
// bundle of the build.
function systemOf() {
  if (process.platform === "darwin" && process.arch === "arm64") {
    return { name: "macos", key: "darwin-aarch64-app", bundles: "app" };
  }
  if (process.platform === "win32" && process.arch === "x64") {
    return { name: "windows", key: "windows-x86_64-nsis", bundles: "nsis" };
  }
  if (process.platform === "linux" && process.arch === "x64") {
    return { name: "linux", key: "linux-x86_64-appimage", bundles: "appimage,deb" };
  }
  console.error("update-smoke: this test runs on macOS (Apple silicon), Windows x64 or Linux x64");
  return process.exit(2);
}

const inCi = () => process.env.GITHUB_ACTIONS === "true" || process.env.CI === "true";

// An environment for a tool of the build: no signing key of Tauri. The build
// must not sign anything (section 3: no `createUpdaterArtifacts`).
function toolEnv(extra = {}) {
  const env = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => !/^TAURI_SIGNING_/i.test(name)),
  );
  return { ...env, ...extra };
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { stdio: "inherit", cwd: root, ...options });
  if (result.error || result.status !== 0) {
    fail(
      `${command} ${args[0] ?? ""} failed (${result.error?.message ?? `status ${result.status}`})`,
    );
  }
  return result;
}

// A command whose output the script reads. `quiet`: the output is never
// printed, also after a failure (for a command that can print a key).
function output(command, args, options = {}) {
  const { quiet, ...rest } = options;
  const result = spawnSync(command, args, { encoding: "utf8", timeout: 60_000, ...rest });
  if (result.error || result.status !== 0) {
    const detail = quiet ? "" : `: ${(result.stderr ?? "").trim()}`;
    fail(`${command} failed (${result.error?.message ?? `status ${result.status}`})${detail}`);
  }
  return (result.stdout ?? "").trim();
}

function sha256(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

// ---- The version of the build (`src-tauri/Cargo.toml`) ----

const VERSION_PATTERNS = {
  toml: /^(\[package\]\r?\nname = "ai-chatrooms"\r?\nversion = ")[^"]+(")/m,
  lock: /^(\[\[package\]\]\r?\nname = "ai-chatrooms"\r?\nversion = ")[^"]+(")/m,
};

let restoreCargo;

// The version line of the crate in a text, or undefined.
function versionIn(text, pattern) {
  return new RegExp(`${pattern.source.replace('[^"]+(")', '([^"]+)(")')}`, "m").exec(text)?.[2];
}

// A build that a SIGKILL or a lost terminal stopped leaves Cargo.toml and
// Cargo.lock at a test version. A second build would then keep those bytes
// as "the old bytes". So the build refuses when a version line differs from
// the commit HEAD.
function checkCargoVersions() {
  for (const [file, pattern] of [
    [CARGO_TOML, VERSION_PATTERNS.toml],
    [CARGO_LOCK, VERSION_PATTERNS.lock],
  ]) {
    const name = `src-tauri/${file === CARGO_TOML ? "Cargo.toml" : "Cargo.lock"}`;
    const result = spawnSync("git", ["show", `HEAD:${name}`], {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
    });
    if (result.error || result.status !== 0) {
      fail(`cannot read ${name} of HEAD with git: the build needs a git checkout`);
    }
    const here = versionIn(readFileSync(file, "utf8"), pattern);
    const head = versionIn(result.stdout, pattern);
    if (here === undefined || here !== head) {
      fail(
        `${name} has the version ${here} and HEAD has ${head}. An earlier build stopped before it wrote the file back. Set the version line back to ${head} (for example: git checkout -- src-tauri/Cargo.toml src-tauri/Cargo.lock, which also drops each other change of the two files), then build again.`,
      );
    }
  }
}
// The clean-up of `run` after a signal.
let onSignalCleanUp;

// Sets the version of the app crate in Cargo.toml and Cargo.lock. The first
// call keeps the two files as they are; `restoreCargo` writes them back.
function setCargoVersion(version) {
  if (restoreCargo === undefined) {
    const toml = readFileSync(CARGO_TOML);
    const lock = readFileSync(CARGO_LOCK);
    restoreCargo = () => {
      writeFileSync(CARGO_TOML, toml);
      writeFileSync(CARGO_LOCK, lock);
      restoreCargo = undefined;
      say("src-tauri/Cargo.toml and src-tauri/Cargo.lock are as before");
    };
  }
  for (const [file, pattern] of [
    [CARGO_TOML, VERSION_PATTERNS.toml],
    [CARGO_LOCK, VERSION_PATTERNS.lock],
  ]) {
    const text = readFileSync(file, "utf8");
    if (!pattern.test(text)) {
      fail(`no version line of the crate ai-chatrooms in ${file}`);
    }
    writeFileSync(file, text.replace(pattern, `$1${version}$2`));
  }
}

// ---- The checked AppImage tools (scripts/release-linux.mjs) ----

function appImageTools() {
  const text = readFileSync(join(root, "scripts", "release-linux.mjs"), "utf8");
  const pattern =
    /(\w+): \{\s*path: "([^"]+)",\s*url:\s*"(https:\/\/github\.com\/[^"]+)",\s*sha256: "([0-9a-f]{64})",?\s*\}/g;
  const tools = {};
  for (const match of text.matchAll(pattern)) {
    tools[match[1]] = { path: match[2], url: match[3], sha256: match[4] };
  }
  for (const name of ["appRun", "linuxdeploy", "appImagePlugin", "gstreamerPlugin", "runtime"]) {
    if (tools[name] === undefined) {
      fail(`scripts/release-linux.mjs has no tool ${name} in the form that this script reads`);
    }
  }
  return tools;
}

function toolCache() {
  const cache = process.env.XDG_CACHE_HOME;
  return join(cache?.startsWith("/") ? cache : join(homedir(), ".cache"), "tauri");
}

async function prepareTools() {
  const tools = appImageTools();
  const cache = toolCache();
  for (const tool of Object.values(tools)) {
    const file = join(cache, tool.path);
    if (!existsSync(file) || sha256(file) !== tool.sha256) {
      const response = await fetch(tool.url, { signal: AbortSignal.timeout(120_000) });
      if (!response.ok) {
        fail(`cannot download ${tool.url}: HTTP ${response.status}`);
      }
      const bytes = Buffer.from(await response.arrayBuffer());
      const actual = createHash("sha256").update(bytes).digest("hex");
      if (actual !== tool.sha256) {
        fail(`${tool.url} has the SHA-256 ${actual}, not ${tool.sha256}`);
      }
      mkdirSync(dirname(file), { recursive: true });
      writeFileSync(file, bytes);
    }
    chmodSync(file, 0o755);
  }
  return { cache, tools, runtime: join(cache, tools.runtime.path) };
}

function filesIn(folder) {
  if (!existsSync(folder)) {
    return [];
  }
  return readdirSync(folder, { recursive: true, withFileTypes: true })
    .filter((entry) => !entry.isDirectory())
    .map((entry) => join(entry.parentPath, entry.name));
}

// ---- build ----

function bundleDir() {
  return join(root, "src-tauri", "target", "debug", "bundle");
}

function only(folder, pattern, what) {
  const names = existsSync(folder) ? readdirSync(folder).filter((name) => pattern.test(name)) : [];
  if (names.length !== 1) {
    fail(`expected one ${what} in ${folder}, found ${names.length}: ${names.join(", ")}`);
  }
  return join(folder, names[0]);
}

function buildVersion(system, work, version, pubkey, linuxTools) {
  const configFile = join(work, `tauri-${version}.json`);
  writeFileSync(
    configFile,
    JSON.stringify({
      version,
      identifier: IDENTIFIER,
      plugins: {
        updater: {
          pubkey,
          endpoints: [RELEASE_ENDPOINT],
          requireSignedVersion: true,
          windows: { installMode: "passive" },
        },
      },
    }),
  );
  setCargoVersion(version);
  rmSync(bundleDir(), { recursive: true, force: true });
  const extra = linuxTools ? { LDAI_RUNTIME_FILE: linuxTools.runtime } : {};
  say(`build ${version} (debug, bundles ${system.bundles})`);
  const started = Date.now();
  run(
    process.execPath,
    [
      tauriCli,
      "build",
      "--ci",
      "--debug",
      "--bundles",
      system.bundles,
      "--config",
      configFile,
      "--",
      "--locked",
    ],
    { env: toolEnv(extra) },
  );
  say(`built ${version} in ${Math.round((Date.now() - started) / 1000)} s`);

  const files = join(work, "www", "files");
  const out = {};
  if (system.name === "macos") {
    const app = join(bundleDir(), "macos", `${PRODUCT}.app`);
    const shown = output("/usr/libexec/PlistBuddy", [
      "-c",
      "Print :CFBundleShortVersionString",
      join(app, "Contents", "Info.plist"),
    ]);
    if (shown !== version) {
      fail(`the app of the build ${version} has the version ${shown}`);
    }
    out.file = `AI-Chatrooms_${version}_aarch64.app.tar.gz`;
    // As the release makes it (docs/design-updater.md, section 10.1).
    output(
      "/usr/bin/tar",
      ["--no-mac-metadata", "-czf", join(files, out.file), "-C", dirname(app), `${PRODUCT}.app`],
      {
        env: { ...process.env, COPYFILE_DISABLE: "1" },
        timeout: 600_000,
      },
    );
  } else if (system.name === "windows") {
    const setup = only(join(bundleDir(), "nsis"), /\.exe$/i, "NSIS installer");
    if (!setup.includes(`_${version}_`)) {
      fail(`the installer ${setup} does not name the version ${version}`);
    }
    out.file = `AI-Chatrooms_${version}_x64-setup.exe`;
    copyFileSync(setup, join(files, out.file));
  } else {
    const appImage = only(join(bundleDir(), "appimage"), /\.AppImage$/, "AppImage");
    out.file = `AI-Chatrooms_${version}_x86_64.AppImage`;
    copyFileSync(appImage, join(files, out.file));
    chmodSync(join(files, out.file), 0o755);
    if (version === OLD) {
      const deb = only(join(bundleDir(), "deb"), /\.deb$/, "Debian package");
      out.deb = `AI-Chatrooms_${version}_amd64.deb`;
      copyFileSync(deb, join(work, out.deb));
    }
  }
  say(`update file ${out.file}`);
  return out;
}

// Signs `file` for `version` with the key `key` and gives the text of the
// signature. The key file and its password never reach the log.
function sign(keys, key, file, version) {
  output(
    process.execPath,
    [tauriCli, "signer", "sign", "-f", join(keys, key.name), "--app-version", version, file],
    {
      quiet: true,
      env: toolEnv({ CI: "true", TAURI_SIGNING_PRIVATE_KEY_PASSWORD: key.password }),
      timeout: 600_000,
    },
  );
  const sig = `${file}.sig`;
  const text = readFileSync(sig, "utf8");
  rmSync(sig);
  return text;
}

async function build(options) {
  const system = systemOf();
  if (existsSync(options.work) && readdirSync(options.work).length > 0) {
    fail(`the work folder ${options.work} is not empty`);
  }
  checkCargoVersions();
  const work = options.work;
  const keys = join(work, "keys");
  mkdirSync(join(work, "www", "files"), { recursive: true });
  mkdirSync(keys, { mode: 0o700 });
  const started = Date.now();
  try {
    // Two throwaway keys: the key of the build, and another key for the
    // case `badsig`. `signer generate` reads a password only from its
    // command line, where another account of the machine can see it. So the
    // keys have no password: each one is only in a folder that only this
    // account can open, and the script deletes it at the end.
    const made = {};
    for (const name of ["good", "other"]) {
      output(process.execPath, [tauriCli, "signer", "generate", "--ci", "-w", join(keys, name)], {
        quiet: true,
        env: toolEnv({ CI: "true" }),
      });
      made[name] = { name, password: "" };
    }
    const pubkey = readFileSync(join(keys, "good.pub"), "utf8").trim();
    const linuxTools = system.name === "linux" ? await prepareTools() : undefined;
    const before = linuxTools ? filesIn(linuxTools.cache) : [];

    const old = buildVersion(system, work, OLD, pubkey, linuxTools);
    const fresh = buildVersion(system, work, NEW, pubkey, linuxTools);
    if (linuxTools) {
      const added = filesIn(linuxTools.cache).filter((file) => !before.includes(file));
      if (added.length > 0) {
        fail(`Tauri downloaded tools with no check of their hash: ${added.join(", ")}`);
      }
    }

    const files = join(work, "www", "files");
    const signatures = {
      good: sign(keys, made.good, join(files, fresh.file), NEW),
      badsig: sign(keys, made.other, join(files, fresh.file), NEW),
      older: sign(keys, made.good, join(files, old.file), OLDER),
    };
    // The verify script of the release checks the good signature too.
    writeFileSync(join(files, `${fresh.file}.sig`), signatures.good);
    run(process.execPath, [
      join(root, "scripts", "verify-update-files.mjs"),
      "--file",
      join(files, fresh.file),
      "--version",
      NEW,
      "--pubkey",
      join(keys, "good.pub"),
    ]);
    rmSync(join(files, `${fresh.file}.sig`));

    writeFileSync(
      join(work, "build.json"),
      JSON.stringify(
        {
          system: system.name,
          // The source tree of the build: a debug build with no
          // AICHATROOMS_DATA_DIR opens `.dev-data/` of this folder.
          root,
          old: { file: old.file, sha256: sha256(join(files, old.file)) },
          new: { file: fresh.file, sha256: sha256(join(files, fresh.file)) },
          deb: old.deb,
          signatures,
        },
        null,
        2,
      ),
    );
    say(`build: done in ${Math.round((Date.now() - started) / 1000)} s`);
  } finally {
    rmSync(keys, { recursive: true, force: true });
    for (const version of [OLD, NEW]) {
      rmSync(join(work, `tauri-${version}.json`), { force: true });
    }
    restoreCargo?.();
  }
}

// ---- The app log ----

const COLOUR_CODE = new RegExp(`${String.fromCharCode(27)}\\[[0-9;]*[A-Za-z]`, "g");

// The lines of the log after the byte `offset`. A line is
// `<time> <level> <target>: <message> <fields>`.
function logLines(ctx, offset = 0) {
  const bytes = (() => {
    try {
      return readFileSync(ctx.logPath);
    } catch (error) {
      if (error.code === "ENOENT") {
        return Buffer.alloc(0);
      }
      throw error;
    }
  })();
  return bytes
    .subarray(offset)
    .toString("utf8")
    .replace(COLOUR_CODE, "")
    .replace(/\r/g, "")
    .split("\n")
    .filter((line) => line !== "");
}

function logSize(ctx) {
  try {
    return statSync(ctx.logPath).size;
  } catch {
    return 0;
  }
}

// The whole message: it ends the line, or the first field follows it.
export function isLine(line, message) {
  if (line.endsWith(`: ${message}`)) {
    return true;
  }
  const escaped = message.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`: ${escaped} [A-Za-z_][A-Za-z0-9_.]*=`).test(line);
}

export function linesOf(lines, message) {
  return lines.filter((line) => isLine(line, message));
}

// The value of a field of a line. A text field is a quoted string with
// Rust escapes (`version="0.1.0"`). A number and a field with `%` are as they
// are, also with spaces (`pid=4242`, `data_dir=C:\\Users\\a b\\data`): the
// value ends at the next ` <name>=` or at the end of the line.
export function field(line, name) {
  const match = new RegExp(
    `(?:^|\\s)${name}=("(?:[^"\\\\]|\\\\.)*"(?=\\s|$)|.*?)(?=\\s[A-Za-z_][A-Za-z0-9_.]*=|$)`,
  ).exec(line ?? "");
  if (!match) {
    return undefined;
  }
  const value = match[1];
  return value.startsWith('"') && value.endsWith('"') && value.length >= 2
    ? value.slice(1, -1).replace(/\\(.)/g, "$1")
    : value;
}

function printLogTail(ctx, count = 80) {
  if (!ctx?.logPath) {
    return;
  }
  const lines = logLines(ctx);
  if (lines.length === 0) {
    console.error("update-smoke: the app log is empty or missing");
    return;
  }
  console.error(`update-smoke: the last ${Math.min(count, lines.length)} lines of the app log:`);
  for (const line of lines.slice(-count)) {
    console.error(`  ${line}`);
  }
}

// ---- Processes: one record is { pid, started, path } ----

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

// Windows ignores the case of a path.
export function samePath(one, other) {
  if (one === undefined || other === undefined) {
    return false;
  }
  return process.platform === "win32" ? one.toLowerCase() === other.toLowerCase() : one === other;
}

function windowsElevated() {
  return (
    powershell(
      "([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)",
    ) === "True"
  );
}

const WINDOWS_PROCESS =
  "ForEach-Object { '{0}|{1}|{2}|{3}|{4}' -f $_.ProcessId, $_.ParentProcessId, $_.CreationDate.ToFileTimeUtc(), $_.ExecutablePath, $_.CommandLine }";

function parseWindows(out) {
  return out
    .split(/\r?\n/)
    .filter((line) => line.trim() !== "")
    .map((line) => {
      const [pid, parent, started, path, ...args] = line.split("|");
      return { pid: Number(pid), parent: Number(parent), started, path, args: args.join("|") };
    });
}

const MAC_PS = /^\s*(\d+)\s+(\d+)\s+(\w{3} \w{3} [ \d]\d \d\d:\d\d:\d\d \d{4})\s+(.*)$/;

function macProcesses(args) {
  const result = spawnSync("/bin/ps", args, { encoding: "utf8", timeout: 10_000 });
  if (result.error) {
    fail(`ps failed: ${result.error.message}`);
  }
  return (result.stdout ?? "")
    .split("\n")
    .map((line) => MAC_PS.exec(line))
    .filter(Boolean)
    .map((m) => ({
      pid: Number(m[1]),
      parent: Number(m[2]),
      started: m[3],
      path: m[4],
      args: m[4],
    }));
}

function linuxProcess(pid) {
  let stat;
  try {
    stat = readFileSync(`/proc/${pid}/stat`, "utf8");
  } catch {
    return undefined;
  }
  const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
  if (fields[0] === "Z" || fields[0] === "X") {
    return undefined;
  }
  let path = "";
  let args = "";
  try {
    path = readlinkSync(`/proc/${pid}/exe`);
  } catch {}
  try {
    args = readFileSync(`/proc/${pid}/cmdline`, "utf8").split("\0").join(" ");
  } catch {}
  return { pid, parent: Number(fields[1]), started: fields[19], path, args };
}

function linuxEnvironment(pid) {
  try {
    const env = {};
    for (const entry of readFileSync(`/proc/${pid}/environ`, "utf8").split("\0")) {
      const equals = entry.indexOf("=");
      if (equals > 0) {
        env[entry.slice(0, equals)] = entry.slice(equals + 1);
      }
    }
    return env;
  } catch {
    return {};
  }
}

// The facts of a pid, or undefined when no process has it.
function processOf(pid) {
  if (process.platform === "win32") {
    return parseWindows(
      powershell(
        `Get-CimInstance -ClassName Win32_Process -Filter ('ProcessId = ' + $env:SMOKE_PID) | ${WINDOWS_PROCESS}`,
        { SMOKE_PID: String(pid) },
      ),
    )[0];
  }
  if (process.platform === "darwin") {
    return macProcesses(["-o", "pid=,ppid=,lstart=,args=", "-p", String(pid)])[0];
  }
  return linuxProcess(pid);
}

function childrenOf(pid) {
  if (process.platform === "win32") {
    return parseWindows(
      powershell(
        `Get-CimInstance -ClassName Win32_Process -Filter ('ParentProcessId = ' + $env:SMOKE_PID) | ${WINDOWS_PROCESS}`,
        { SMOKE_PID: String(pid) },
      ),
    );
  }
  if (process.platform === "darwin") {
    return macProcesses(["-A", "-o", "pid=,ppid=,lstart=,args="]).filter(
      (one) => one.parent === pid,
    );
  }
  return readdirSync("/proc")
    .filter((name) => /^\d+$/.test(name))
    .map((name) => linuxProcess(Number(name)))
    .filter((one) => one !== undefined && one.parent === pid);
}

// A record still runs: the same pid with the same start time.
function stillRuns(record) {
  return record !== undefined && processOf(record.pid)?.started === record.started;
}

function describe(record) {
  return `pid ${record.pid}`;
}

// Asks a process to end as a user does: SIGTERM, or on Windows a close
// message to its windows (taskkill with no /F).
function askToEnd(record) {
  if (!stillRuns(record)) {
    return;
  }
  if (process.platform === "win32") {
    spawnSync("taskkill", ["/PID", String(record.pid)], { encoding: "utf8", timeout: 10_000 });
  } else {
    process.kill(record.pid, "SIGTERM");
  }
}

function forceEnd(record) {
  if (!stillRuns(record)) {
    return;
  }
  console.error(`update-smoke: end ${describe(record)}`);
  try {
    // On Windows node ends the process with TerminateProcess.
    process.kill(record.pid, "SIGKILL");
  } catch (error) {
    // ESRCH: it ended between the check and the signal.
    if (error.code !== "ESRCH") {
      console.error(`update-smoke: cannot end ${describe(record)}: ${error.message}`);
    }
  }
}

async function waitGone(records, limitMs) {
  const left = await until(() => {
    const running = records.filter(stillRuns);
    return running.length === 0 ? [] : undefined;
  }, limitMs);
  return left === undefined ? records.filter(stillRuns) : [];
}

// ---- The systems ----

// The folders and files that macOS and WebKit can write for the test
// identifier in the `Library` folder of the account. The app gets
// CFFIXED_USER_HOME (the throwaway home) too, but a helper process of
// WebKit can still use the real folder. The script refuses to run when one
// of these is there, and at the end removes each one that the run made.
function macLibraryPaths() {
  const library = join(homedir(), "Library");
  return [
    join(library, "Application Support", IDENTIFIER),
    join(library, "Caches", IDENTIFIER),
    join(library, "WebKit", IDENTIFIER),
    join(library, "HTTPStorages", IDENTIFIER),
    join(library, "HTTPStorages", `${IDENTIFIER}.binarycookies`),
    join(library, "Preferences", `${IDENTIFIER}.plist`),
    join(library, "Saved Application State", `${IDENTIFIER}.savedState`),
  ];
}

const macos = {
  install(ctx) {
    const folder = join(ctx.work, "Applications");
    mkdirSync(folder, { recursive: true });
    output("/usr/bin/tar", ["-xzf", join(ctx.files, ctx.build.old.file), "-C", folder], {
      timeout: 300_000,
    });
    ctx.bundle = join(folder, `${PRODUCT}.app`);
    ctx.programDir = join(ctx.bundle, "Contents", "MacOS");
    say(`installed 0.0.1 at ${ctx.bundle}`);
  },
  reinstall(ctx) {
    rmSync(ctx.bundle, { recursive: true, force: true });
    macos.install(ctx);
  },
  version(ctx) {
    return output("/usr/libexec/PlistBuddy", [
      "-c",
      "Print :CFBundleShortVersionString",
      join(ctx.bundle, "Contents", "Info.plist"),
    ]);
  },
  // As Finder starts it: no variable of this shell reaches the app. `-g`
  // keeps the window behind the other windows, as the restart of the
  // updater does (`open -n -g`).
  start(ctx, env) {
    const args = Object.entries(env).flatMap(([name, value]) => ["--env", `${name}=${value}`]);
    output("/usr/bin/env", ["-i", "/usr/bin/open", "-n", "-g", ...args, ctx.bundle], {
      timeout: 30_000,
    });
    return undefined;
  },
  runsHere(ctx, record) {
    return record.args.startsWith(`${ctx.programDir}/`);
  },
  uninstall() {},
};

// The registry keys of the NSIS installer of Tauri: `Software\<publisher>\
// <product>` and the uninstall key `<product>`. The publisher is the second
// part of the identifier when `bundle.publisher` is not set: `aichatrooms`
// for the test identifier and for the real app. So the test build and a
// real install share these keys (and the shortcuts), and the installer
// reads the folder of the last install from them.
function windowsRegistryKeys() {
  const conf = JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"));
  const publisher = conf.bundle?.publisher ?? IDENTIFIER.split(".")[1];
  return [
    `HKCU:\\Software\\${publisher}\\${PRODUCT}`,
    `HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\${PRODUCT}`,
  ];
}

function windowsKeysThere() {
  return windowsRegistryKeys().filter(
    (key) => powershell("Test-Path -LiteralPath $env:SMOKE_KEY", { SMOKE_KEY: key }) === "True",
  );
}

const windows = {
  installDir() {
    if (!process.env.LOCALAPPDATA) {
      fail("LOCALAPPDATA is not set");
    }
    return join(process.env.LOCALAPPDATA, PRODUCT);
  },
  // The folders of the test identifier that the uninstall removes.
  identifierDirs() {
    return [process.env.APPDATA, process.env.LOCALAPPDATA]
      .filter((folder) => folder)
      .map((folder) => join(folder, IDENTIFIER));
  },
  // Before the first install: no copy of the app may be on this account.
  preflight() {
    const dir = windows.installDir();
    if (existsSync(dir)) {
      fail(`${dir} exists: the test does not install over an app that is there`);
    }
    const there = windows.identifierDirs().filter((folder) => existsSync(folder));
    if (there.length > 0) {
      fail(
        `folders of the test identifier are there from an earlier run: ${there.join(", ")}. Remove them, then run again.`,
      );
    }
    const keys = windowsKeysThere();
    if (keys.length > 0) {
      fail(
        `the registry has ${keys.join(" and ")}: a copy of the app is installed on this account, and the installer would install over it`,
      );
    }
  },
  install(ctx) {
    const dir = windows.installDir();
    if (existsSync(dir)) {
      fail(`${dir} exists: the test does not install over an app that is there`);
    }
    // The default per-user folder, given with /D= so that the installer does
    // not take the folder of an earlier install from the registry. /D= must
    // be the last argument, with no quotes, also with a space in the path.
    // With no /R, the installer does not start the app.
    const result = spawnSync(join(ctx.files, ctx.build.old.file), ["/S", `/D=${dir}`], {
      encoding: "utf8",
      timeout: 300_000,
      windowsVerbatimArguments: true,
    });
    if (result.error || result.status !== 0) {
      fail(`the silent install failed (${result.error?.message ?? `status ${result.status}`})`);
    }
    ctx.installed = dir;
    const programs = readdirSync(dir).filter(
      (name) => /\.exe$/i.test(name) && name.toLowerCase() !== "uninstall.exe",
    );
    if (programs.length !== 1) {
      fail(`expected one app in ${dir}, found: ${programs.join(", ")}`);
    }
    ctx.program = join(dir, programs[0]);
    say(`installed 0.0.1 at ${ctx.program}`);
    // The keys that the preflight checks are the keys of this installer.
    const keys = windowsKeysThere();
    if (keys.length !== windowsRegistryKeys().length) {
      fail(
        `the install wrote other registry keys than the test checks (found: ${keys.join(", ") || "none"})`,
      );
    }
  },
  reinstall(ctx) {
    windows.uninstall(ctx);
    if (ctx.installed) {
      fail("the uninstall before the second install failed");
    }
    windows.install(ctx);
  },
  version(ctx) {
    return powershell("(Get-Item -LiteralPath $env:SMOKE_FILE).VersionInfo.ProductVersion", {
      SMOKE_FILE: ctx.program,
    });
  },
  start(ctx, env) {
    // Windows ignores the case of a variable name: remove each spelling of
    // an AICHATROOMS_ variable of this process first.
    const base = Object.fromEntries(
      Object.entries(process.env).filter(([name]) => !/^(AICHATROOMS_|TAURI_)/i.test(name)),
    );
    const child = spawn(ctx.program, [], { env: { ...base, ...env }, stdio: "ignore" });
    child.on("error", () => {});
    return child;
  },
  runsHere(ctx, record) {
    return record.path.toLowerCase() === ctx.program.toLowerCase();
  },
  uninstall(ctx) {
    if (!ctx.installed) {
      return;
    }
    const dir = ctx.installed;
    // `_?=` makes the uninstaller run in place and wait. It must be the
    // last argument, with no quotes, also with a space in the path.
    // `/DELETEAPPDATA` also removes the key `Software\<publisher>\<product>`
    // (with no such flag the uninstaller keeps it) and the folders of the
    // test identifier in %APPDATA% and %LOCALAPPDATA% (the data of WebView2).
    // The identifier is the test identifier, never the one of the real app.
    const result = spawnSync(join(dir, "uninstall.exe"), ["/S", "/DELETEAPPDATA", `_?=${dir}`], {
      encoding: "utf8",
      timeout: 300_000,
      windowsVerbatimArguments: true,
    });
    if (result.error || result.status !== 0) {
      console.error(
        `update-smoke: the silent uninstall failed (${result.error?.message ?? `status ${result.status}`}); the app stays in ${dir}`,
      );
      return;
    }
    rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
    ctx.installed = undefined;
    const left = windowsKeysThere();
    if (left.length > 0) {
      console.error(`update-smoke: the uninstall left ${left.join(" and ")}`);
    }
    say("uninstalled");
  },
};

const linux = {
  install(ctx) {
    const folder = join(ctx.work, "apps");
    mkdirSync(folder, { mode: 0o700, recursive: true });
    ctx.appImage = join(folder, "AI-Chatrooms.AppImage");
    copyFileSync(join(ctx.files, ctx.build.old.file), ctx.appImage);
    chmodSync(ctx.appImage, 0o755);
    say(`installed 0.0.1 at ${ctx.appImage}`);
  },
  reinstall(ctx) {
    rmSync(ctx.appImage, { force: true });
    copyFileSync(join(ctx.files, ctx.build.old.file), ctx.appImage);
    chmodSync(ctx.appImage, 0o755);
    say(`installed 0.0.1 again at ${ctx.appImage}`);
  },
  version(ctx) {
    const hash = sha256(ctx.appImage);
    if (hash === ctx.build.old.sha256) {
      return OLD;
    }
    return hash === ctx.build.new.sha256 ? NEW : `unknown (SHA-256 ${hash})`;
  },
  start(ctx, env) {
    const outputFile = join(ctx.work, `output-${Date.now()}.log`);
    const fd = openSync(outputFile, "w");
    const child = spawn(ctx.appImage, [], { env, cwd: ctx.work, stdio: ["ignore", fd, fd] });
    closeSync(fd);
    child.on("error", () => {});
    return child;
  },
  runsHere(ctx, record) {
    return linuxEnvironment(record.pid).APPIMAGE === ctx.appImage;
  },
  uninstall() {},
};

// ---- run ----

function cliOverrideVariables() {
  const catalog = JSON.parse(readFileSync(join(root, "src-tauri", "providers.json"), "utf8"));
  return Object.values(catalog.providers).map(
    ({ executableName }) =>
      `AICHATROOMS_CLI_${executableName.replace(/[^A-Za-z0-9]/g, "_").toUpperCase()}`,
  );
}

function appEnv(ctx, caseName) {
  const env = {
    AICHATROOMS_DATA_DIR: ctx.dataDir,
    AICHATROOMS_UPDATE_ENDPOINT: `${ctx.base}/${caseName}/latest.json`,
    AICHATROOMS_UPDATE_NOW: "1",
    AICHATROOMS_NO_LOGIN_SHELL: "1",
    HOME: ctx.home,
  };
  // A path that does not exist: the app finds no CLI and runs none.
  for (const variable of cliOverrideVariables()) {
    env[variable] = join(ctx.work, "no-cli");
  }
  if (process.platform === "darwin") {
    // The home of CoreFoundation (NSHomeDirectory), for the files of the app
    // in `Library`.
    env.CFFIXED_USER_HOME = ctx.home;
  }
  if (process.platform === "linux") {
    Object.assign(env, {
      PATH: "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
      LANG: "C.UTF-8",
      SHELL: "/bin/sh",
      DISPLAY: ctx.display,
      XDG_RUNTIME_DIR: ctx.runtimeDir,
    });
  }
  return env;
}

function startServer(ctx) {
  return new Promise((done, reject) => {
    const server = createServer((request, response) => {
      const url = new URL(request.url ?? "/", "http://127.0.0.1");
      ctx.requests.push(url.pathname);
      const manifest = /^\/([a-z]+)\/latest\.json$/.exec(url.pathname);
      const file = /^\/files\/([A-Za-z0-9._-]+)$/.exec(url.pathname);
      if (request.method !== "GET") {
        response.writeHead(405).end();
      } else if (manifest && ctx.manifests[manifest[1]]) {
        const body = JSON.stringify(ctx.manifests[manifest[1]]);
        response.writeHead(200, {
          "Content-Type": "application/json",
          "Content-Length": Buffer.byteLength(body),
        });
        response.end(body);
      } else if (file && [ctx.build.old.file, ctx.build.new.file].includes(file[1])) {
        const path = join(ctx.files, file[1]);
        response.writeHead(200, {
          "Content-Type": "application/octet-stream",
          "Content-Length": statSync(path).size,
        });
        createReadStream(path).pipe(response);
      } else {
        response.writeHead(404).end();
      }
    });
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => done(server));
  });
}

function startScreen(ctx) {
  const screen = spawn(
    "Xvfb",
    ["-displayfd", "3", "-screen", "0", "1280x860x24", "-nolisten", "tcp"],
    { stdio: ["ignore", "ignore", "ignore", "pipe"] },
  );
  ctx.screen = screen;
  screen.on("error", () => {});
  let text = "";
  screen.stdio[3].on("data", (chunk) => {
    text += chunk;
    if (text.includes("\n")) {
      ctx.display = `:${text.trim()}`;
    }
  });
}

// The records of each process that the script started or found as a part
// of the app, for the clean-up.
function track(ctx, record) {
  if (
    record &&
    !ctx.tracked.some((one) => one.pid === record.pid && one.started === record.started)
  ) {
    ctx.tracked.push(record);
  }
  return record;
}

// Waits for a complete start of `version` in the log after `offset`: the
// line "the core starts" with that version, and the line "the core is ready"
// with the same pid. `notPid`: a pid that the start must not have.
async function waitForStart(ctx, { offset, version, notPid, child }) {
  let lines = [];
  const found = await until(() => {
    lines = logLines(ctx, offset);
    for (const ready of linesOf(lines, "the core is ready")) {
      const pid = field(ready, "pid");
      const start = linesOf(lines, "the core starts").find((line) => field(line, "pid") === pid);
      if (start && field(start, "version") === version && Number(pid) !== notPid) {
        const own = lines.slice(lines.indexOf(start), lines.indexOf(ready) + 1);
        return { pid: Number(pid), start, ready, own };
      }
    }
    if (child && child.exitCode !== null) {
      return null;
    }
    return undefined;
  }, READY_LIMIT_MS);
  if (found === null) {
    fail(`the app ended with the exit code ${child.exitCode} before its core was ready`);
  }
  if (found === undefined) {
    diagnoseNoStart(ctx, Date.now() - READY_LIMIT_MS);
    fail(`no complete start of ${version} in ${READY_LIMIT_MS / 1000} s`);
  }
  // The line "data directory" of this start: between its line "the core
  // starts" and its line "the core is ready", not a line of an earlier start.
  const dataLine = linesOf(found.own, "data directory").find((line) =>
    samePath(field(line, "data_dir"), ctx.dataDir),
  );
  if (!dataLine) {
    fail(`the start of ${version} has no line "data directory" with the temporary data directory`);
  }
  const record = track(ctx, processOf(found.pid));
  if (record === undefined) {
    fail(`the core of ${version}, pid ${found.pid}, ended at once`);
  }
  if (!ctx.system.runsHere(ctx, record)) {
    fail(`pid ${found.pid} does not run the installed app`);
  }
  const watchdog = await until(
    () => childrenOf(found.pid).find((one) => one.args.includes("--watchdog")),
    SHORT_LIMIT_MS,
  );
  if (watchdog === undefined) {
    fail(`the core of ${version}, pid ${found.pid}, has no watchdog`);
  }
  track(ctx, watchdog);
  say(`${version} is ready: core pid ${found.pid}, watchdog pid ${watchdog.pid}`);
  return { core: record, watchdog, lines: found, dataLine };
}

async function launch(ctx, caseName, version) {
  const offset = logSize(ctx);
  const requests = ctx.requests.length;
  const child = ctx.system.start(ctx, appEnv(ctx, caseName));
  if (child?.pid !== undefined) {
    // The process that the script started. On Linux with FUSE and on
    // Windows it is the core itself.
    const record = processOf(child.pid);
    track(ctx, record);
  }
  const started = await waitForStart(ctx, { offset, version, child });
  return { ...started, offset, requests, child };
}

async function stop(app, what) {
  askToEnd(app.core);
  const left = await waitGone([app.core, app.watchdog], STOP_LIMIT_MS);
  if (left.length > 0) {
    fail(
      `${what}: ${left.map(describe).join(", ")} still run ${STOP_LIMIT_MS / 1000} s after the request to end`,
    );
  }
  say(`${what}: the core and its watchdog ended`);
}

function check(ctx, name, ok, evidence) {
  if (!ok) {
    fail(`${name}${evidence ? ` (${evidence})` : ""}`);
  }
  ctx.passed.push(name);
  say(`PASS ${name}${evidence ? `: ${evidence}` : ""}`);
}

// A part that the run did not test or cannot prove. It is not a check and
// does not add to the count: the last line counts these parts, and in CI
// each one is also a notice of the job.
function notTested(ctx, text) {
  ctx.gaps.push(text);
  say(text);
}

// The time of a log line of the core, in ms (the line starts with an
// ISO 8601 time with microseconds; Date.parse takes milliseconds).
export function lineTime(line) {
  const match = /^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,3})?)\d*Z/.exec(line ?? "");
  return match ? Date.parse(`${match[1]}Z`) : undefined;
}

function newRequests(ctx, app) {
  return ctx.requests.slice(app.requests);
}

async function caseOlder(ctx) {
  say("case older: latest.json offers 0.0.0");
  const app = await launch(ctx, "older", OLD);
  const asked = await until(
    () => (newRequests(ctx, app).includes("/older/latest.json") ? true : undefined),
    CHECK_LIMIT_MS,
  );
  check(ctx, "older: the app asks for latest.json", asked === true);
  // The check ends with no log line when it finds no newer version.
  await sleep(5_000);
  const lines = logLines(ctx, app.offset);
  check(
    ctx,
    "older: the check does not fail and offers nothing",
    linesOf(lines, "the check for updates failed").length === 0 &&
      linesOf(lines, "a newer version is available").length === 0,
  );
  check(
    ctx,
    "older: the app downloads nothing",
    !newRequests(ctx, app).some((path) => path.startsWith("/files/")),
  );
  check(ctx, "older: 0.0.1 runs on", stillRuns(app.core), describe(app.core));
  check(ctx, "older: the installed app is still 0.0.1", ctx.system.version(ctx) === OLD);
  await stop(app, "older");
}

async function caseBadSignature(ctx) {
  say("case badsig: latest.json offers 0.0.2 with a signature of another key");
  const app = await launch(ctx, "badsig", OLD);
  const failed = await until(
    () => linesOf(logLines(ctx, app.offset), "the download of the update failed")[0],
    CHECK_LIMIT_MS,
  );
  check(
    ctx,
    "badsig: the download fails with a signature error",
    /signature/i.test(field(failed, "error") ?? ""),
    failed,
  );
  check(
    ctx,
    "badsig: the app downloaded the package",
    newRequests(ctx, app).includes(`/files/${ctx.build.new.file}`),
  );
  await sleep(3_000);
  const lines = logLines(ctx, app.offset);
  check(
    ctx,
    "badsig: the core does not stop for an install",
    linesOf(lines, "the core stops for the install").length === 0,
  );
  check(ctx, "badsig: 0.0.1 runs on", stillRuns(app.core), describe(app.core));
  check(ctx, "badsig: the installed app is still 0.0.1", ctx.system.version(ctx) === OLD);
  check(ctx, "badsig: no update.json", !existsSync(join(ctx.dataDir, RECORD_FILE)));
  await stop(app, "badsig");
}

// After a failed start of 0.0.2: what the script can see, for the report.
// It changes nothing, but it tracks a process of the installed app that a
// log names, so that the clean-up ends it.
function diagnoseNoStart(ctx, since) {
  try {
    say(`diagnosis: the installed app has the version ${ctx.system.version(ctx)}`);
  } catch (error) {
    say(`diagnosis: cannot read the version of the installed app: ${error.message}`);
  }
  if (process.platform === "win32") {
    const running = parseWindows(
      powershell(
        `Get-CimInstance -ClassName Win32_Process | Where-Object { $_.ExecutablePath -and ($_.ExecutablePath.StartsWith($env:SMOKE_DIR, [StringComparison]::OrdinalIgnoreCase) -or $_.ExecutablePath.StartsWith($env:TEMP, [StringComparison]::OrdinalIgnoreCase)) } | ${WINDOWS_PROCESS}`,
        { SMOKE_DIR: ctx.installed ?? "?" },
      ),
    );
    say(
      `diagnosis: ${running.length} processes run from the install folder or the temporary folder`,
    );
    for (const one of running) {
      say(`  pid ${one.pid}, parent ${one.parent}: ${one.args || one.path}`);
    }
  }
  // A debug build with no AICHATROOMS_DATA_DIR uses `.dev-data/` of its
  // source tree (src-tauri/src/data_dir.rs): did the new start lose it?
  const devLog = join(root, ".dev-data", LOG_FILE);
  if (existsSync(devLog) && statSync(devLog).mtimeMs >= since - 60_000) {
    say(`diagnosis: the log of the debug data directory ${devLog} changed during the test:`);
    const lines = readFileSync(devLog, "utf8")
      .replace(/\r/g, "")
      .split("\n")
      .filter((line) =>
        [
          "the core starts",
          "data directory",
          "the core is ready",
          "the last start installed an update",
        ].some((message) => isLine(line, message)),
      );
    for (const line of lines.slice(-12)) {
      say(`  ${line}`);
    }
    for (const line of linesOf(lines, "the core starts")) {
      const record = processOf(Number(field(line, "pid")));
      if (record && ctx.system.runsHere(ctx, record)) {
        track(ctx, record);
      }
    }
  } else {
    say("diagnosis: the debug data directory of the source tree has no new log");
  }
}

async function caseUpdate(ctx) {
  say("case update: latest.json offers 0.0.2 with a true signature");
  const old = await launch(ctx, "good", OLD);
  const oldImage = process.platform === "linux" ? linuxEnvironment(old.core.pid).APPDIR : undefined;

  // The script only watches: the app downloads, installs and ends by itself.
  const ended = await until(() => (stillRuns(old.core) ? undefined : true), UPDATE_LIMIT_MS);
  check(ctx, "update: 0.0.1 ends by itself", ended === true, describe(old.core));
  // Section 7.2, step 4: the watchdog ends before the install, so it is gone
  // when the core is gone. No wait.
  check(
    ctx,
    "update: the watchdog of 0.0.1 is gone when its core is gone",
    !stillRuns(old.watchdog),
    describe(old.watchdog),
  );
  const fresh = await waitForStart(ctx, { offset: old.offset, version: NEW, notPid: old.core.pid });
  check(
    ctx,
    'update: the new start has "the core starts" with version 0.0.2 and "the core is ready" with the same pid',
    true,
    `${fresh.lines.start} / ${fresh.lines.ready}`,
  );
  const lines = logLines(ctx, old.offset);
  const stops = linesOf(lines, "the core stops for the install")[0];
  check(ctx, "update: 0.0.1 stops its core for the install", stops !== undefined, stops);
  const now = linesOf(lines, "AICHATROOMS_UPDATE_NOW: the restart starts with no click")[0];
  check(ctx, "update: the debug build starts the install with no click", now !== undefined, now);
  if (process.platform !== "win32") {
    // On Windows the installer ends the old app (section 6.2), so the old
    // app writes no line after the start of the installer.
    const installed = linesOf(lines, "the update is installed; the app starts again")[0];
    check(ctx, "update: 0.0.1 logs the install", installed !== undefined, installed);
  }
  check(
    ctx,
    "update: the core and the watchdog of 0.0.1 are still gone",
    !stillRuns(old.core) && !stillRuns(old.watchdog),
    `core pid ${old.core.pid}, watchdog pid ${old.watchdog.pid}`,
  );
  if (oldImage) {
    const unmounted = await until(
      () =>
        readFileSync("/proc/self/mountinfo", "utf8").includes(` ${oldImage} `) ? undefined : true,
      SHORT_LIMIT_MS,
    );
    check(ctx, "update: the image of 0.0.1 is no longer mounted", unmounted === true, oldImage);
  }
  const freshLines = logLines(ctx, old.offset);
  // The core writes its log in the data directory that it resolved, so a
  // start of 0.0.2 in this log proves the same folder; its own line "data
  // directory" names it. On an elevated Windows runner the folder comes from
  // the rule of a debug build (source=DevTree), as a release build takes its
  // folder from the OS and not from a variable.
  check(
    ctx,
    'update: the new start writes its log in the same data directory, and its line "data directory" names it',
    fresh.dataLine !== undefined,
    fresh.dataLine,
  );
  const result = linesOf(freshLines, "the last start installed an update")[0];
  check(ctx, "update: the new start reads update.json", result !== undefined, result);
  check(ctx, "update: the installed app is 0.0.2", ctx.system.version(ctx) === NEW);
  check(
    ctx,
    "update: 0.0.2 runs from the place of 0.0.1",
    ctx.system.runsHere(ctx, fresh.core),
    describe(fresh.core),
  );
  const backups = join(ctx.dataDir, "backups");
  const copies = existsSync(backups)
    ? readdirSync(backups).filter((name) => /^before-0\.0\.2-\d{8}T\d{6}Z\.db$/.test(name))
    : [];
  check(ctx, "update: the database copy for 0.0.2 exists", copies.length === 1, copies.join(", "));
  const recordGone = await until(
    () => (existsSync(join(ctx.dataDir, RECORD_FILE)) ? undefined : true),
    SHORT_LIMIT_MS,
  );
  check(ctx, "update: update.json is gone after the complete start", recordGone === true);
  await watchNewVersion(ctx, old, fresh, "update");

  await stop(fresh, "update");
  const { DatabaseSync } = await import("node:sqlite");
  const lastStarted = (path) => {
    const db = new DatabaseSync(path, { readOnly: true });
    try {
      return db.prepare("SELECT value FROM app_meta WHERE key = 'app.lastStartedVersion'").get()
        ?.value;
    } finally {
      db.close();
    }
  };
  const inDatabase = lastStarted(join(ctx.dataDir, DATABASE));
  check(
    ctx,
    "update: the database opens and names 0.0.2 as its last start",
    inDatabase === NEW,
    inDatabase,
  );
  const inCopy = lastStarted(join(backups, copies[0]));
  check(ctx, "update: the copy holds the state of 0.0.1", inCopy === OLD, inCopy);
}

// P2-1 of the review of PR #603: 0.0.2 must make its own first check (10 s
// after its ready line), find no newer version, download nothing, and still
// run some seconds after it. An update loop or a crash after the start fails.
async function watchNewVersion(ctx, old, fresh, what) {
  const checks = () => newRequests(ctx, old).filter((path) => path === "/good/latest.json").length;
  if (ctx.newVersionHasNoVariables) {
    // On an elevated Windows runner 0.0.2 gets the environment of the user
    // profile: it has no endpoint and makes no check.
    // The checks of its offer and its download cannot fail here, so they
    // are not made: only the check that 0.0.2 still runs after the time of
    // a first check.
    notTested(
      ctx,
      `NOT TESTED (${what}): the first check of 0.0.2. On an elevated Windows runner it has no endpoint.`,
    );
    await sleep(15_000);
    check(
      ctx,
      `${what}: 0.0.2 and its watchdog still run`,
      stillRuns(fresh.core) && stillRuns(fresh.watchdog),
      `core pid ${fresh.core.pid}, watchdog pid ${fresh.watchdog.pid}`,
    );
    return;
  }
  // 0.0.1 asked one time; the second request is the check of 0.0.2.
  const asked = await until(() => (checks() >= 2 ? true : undefined), CHECK_LIMIT_MS);
  check(ctx, `${what}: 0.0.2 asks for latest.json itself`, asked === true);
  await sleep(AFTER_CHECK_MS);
  const all = logLines(ctx, old.offset);
  const after = all.slice(all.indexOf(fresh.lines.start));
  check(
    ctx,
    `${what}: 0.0.2 finds no newer version and its check does not fail`,
    all.includes(fresh.lines.start) &&
      linesOf(after, "a newer version is available").length === 0 &&
      linesOf(after, "the check for updates failed").length === 0,
  );
  check(
    ctx,
    `${what}: 0.0.2 downloads nothing`,
    newRequests(ctx, old).filter((path) => path.startsWith("/files/")).length === 1,
  );
  check(
    ctx,
    `${what}: 0.0.2 and its watchdog still run`,
    stillRuns(fresh.core) && stillRuns(fresh.watchdog),
    `core pid ${fresh.core.pid}, watchdog pid ${fresh.watchdog.pid}`,
  );
}

const HOLD_LINE = "the app installs an update; the exit waits for the end of the install";

// P1-1 of the review of PR #603 (section 7.2, "No exit during the install"):
// a quit while 0.0.1 installs. On macOS and Linux the script sends SIGTERM
// (what `kill`, a logout or a stop of the system sends): the signal path of
// the hold. A user quits with the Quit menu or a quit Apple event on macOS,
// and with a close of the window on Linux; the test does not send those. On
// Windows it sends the close request to the windows of the process (taskkill
// with no /F). It sends it at the line "the core stops for the install": from
// that line on the phase is `Installing`. The app must hold the exit back,
// finish the install and start 0.0.2 by itself.
async function caseQuit(ctx) {
  say("case quit: a quit while 0.0.1 installs 0.0.2");
  ctx.system.reinstall(ctx);
  check(ctx, "quit: the installed app is 0.0.1 again", ctx.system.version(ctx) === OLD);
  // A new database: the database of the case update has version 0.0.2.
  rmSync(ctx.dataDir, { recursive: true, force: true, maxRetries: 5 });
  mkdirSync(ctx.dataDir);
  const old = await launch(ctx, "good", OLD);
  const stopsLine = await until(
    () => linesOf(logLines(ctx, old.offset), "the core stops for the install")[0],
    UPDATE_LIMIT_MS,
    FAST_POLL_MS,
  );
  if (stopsLine === undefined) {
    fail("quit: 0.0.1 did not start the install");
  }
  // On Windows the script started the core itself, and node holds its
  // process handle until node sees its exit: so the pid is still the pid of
  // 0.0.1, and the check is fast. Elsewhere: the pid and the start time.
  const runsAtQuit =
    process.platform === "win32" && old.child
      ? old.child.exitCode === null && old.child.signalCode === null
      : stillRuns(old.core);
  let windowsAnswer;
  let windowsSent = false;
  if (runsAtQuit) {
    if (process.platform === "win32") {
      const result = spawnSync("taskkill", ["/PID", String(old.core.pid)], {
        encoding: "utf8",
        timeout: 10_000,
      });
      windowsAnswer = `taskkill status ${result.status}: ${`${result.stdout ?? ""}${result.stderr ?? ""}`.trim()}`;
      windowsSent = result.status === 0;
    } else {
      process.kill(old.core.pid, "SIGTERM");
    }
  }
  say(
    `quit: the request to end went to ${describe(old.core)} ${runsAtQuit ? "while it ran" : "after it had ended"}${windowsAnswer ? ` (${windowsAnswer})` : ""}`,
  );
  const ended = await until(() => (stillRuns(old.core) ? undefined : true), UPDATE_LIMIT_MS);
  check(ctx, "quit: 0.0.1 ends", ended === true, describe(old.core));
  const fresh = await waitForStart(ctx, { offset: old.offset, version: NEW, notPid: old.core.pid });
  // waitForStart fails when no complete start of 0.0.2 comes.
  check(ctx, "quit: 0.0.2 starts by itself", true, `${fresh.lines.start} / ${fresh.lines.ready}`);
  const lines = logLines(ctx, old.offset);
  const afterStops = lines.slice(lines.indexOf(stopsLine));
  // The lines of 0.0.1 from the install to its end, for the report.
  const oldEnd = afterStops.indexOf(fresh.lines.start);
  say('quit: the log of 0.0.1 from the line "the core stops for the install":');
  for (const line of afterStops.slice(0, oldEnd < 0 ? 25 : Math.min(oldEnd, 25))) {
    say(`  ${line}`);
  }
  if (process.platform === "win32") {
    // Section 6.2: the plugin starts the installer and ends the process at
    // once, so a quit can reach the app only in the milliseconds before. A
    // close of the window that the app holds back (`prevent_close`) writes
    // no log line, so the script cannot see if the app held it or had
    // already passed the point of no return. It sees that the request went
    // to the running process and that the install and the restart are whole.
    if (runsAtQuit && windowsSent) {
      notTested(
        ctx,
        `NOT PROVEN (quit): the close request went to 0.0.1 while it ran (${windowsAnswer}), but the hold of a window close writes no log line, so the run cannot prove that the app held it back.`,
      );
    } else {
      notTested(
        ctx,
        `NOT TESTED (quit): on Windows the close request did not reach 0.0.1 during the install: ${windowsAnswer ?? "0.0.1 had ended before the request (the app ends at once after it starts the installer, section 6.2)"}.`,
      );
    }
  } else {
    check(ctx, "quit: the request to end reached 0.0.1 while it ran", runsAtQuit);
    const signal = linesOf(afterStops, "exit signal: the app ends gracefully")[0];
    check(ctx, "quit: 0.0.1 gets the quit during the install", signal !== undefined, signal);
    const held = linesOf(afterStops, HOLD_LINE)[0];
    check(ctx, "quit: 0.0.1 holds the exit back", held !== undefined, held);
    const hard = linesOf(afterStops, "the graceful end did not end in time: stop the children")[0];
    check(
      ctx,
      "quit: the limit of the signal thread does not end 0.0.1 first",
      hard === undefined,
      hard,
    );
    const installed = linesOf(afterStops, "the update is installed; the app starts again")[0];
    check(ctx, "quit: 0.0.1 finishes the install", installed !== undefined, installed);
    check(
      ctx,
      "quit: the hold comes before the end of the install",
      afterStops.indexOf(held) < afterStops.indexOf(installed),
    );
    // The signal thread ends the app GRACEFUL_EXIT_LIMIT (7 s) after the
    // signal (process/manager.rs). This is the limit of the product, not of
    // the test: print the time that the install used of it.
    const used = lineTime(installed) - lineTime(signal);
    say(
      `quit: from the signal to "the update is installed": ${Number.isFinite(used) ? `${used} ms` : "unknown"} of the 7000 ms limit of the signal thread`,
    );
  }
  if (process.platform === "linux") {
    check(
      ctx,
      "quit: the AppImage file is at its path",
      existsSync(ctx.appImage) && statSync(ctx.appImage).isFile(),
      ctx.appImage,
    );
  }
  check(ctx, "quit: the installed app is 0.0.2", ctx.system.version(ctx) === NEW);
  check(
    ctx,
    "quit: 0.0.2 runs from the place of 0.0.1",
    ctx.system.runsHere(ctx, fresh.core),
    describe(fresh.core),
  );
  check(
    ctx,
    "quit: the core and the watchdog of 0.0.1 are gone",
    !stillRuns(old.core) && !stillRuns(old.watchdog),
    `core pid ${old.core.pid}, watchdog pid ${old.watchdog.pid}`,
  );
  await stop(fresh, "quit");
}

async function caseDeb(ctx) {
  say("case deb: the Debian package sees 0.0.2 and opens the release page");
  const deb = join(ctx.workBuild, ctx.build.deb);
  const name = output("dpkg-deb", ["-f", deb, "Package"]);
  output("sudo", ["-n", "apt-get", "install", "-y", deb], { timeout: 300_000 });
  ctx.debPackage = name;
  const program = output("dpkg", ["-L", name])
    .split("\n")
    .find((line) => line.startsWith("/usr/bin/"));
  if (!program) {
    fail(`the package ${name} has no program in /usr/bin`);
  }
  // A data directory of its own: the database of the case update has
  // version 0.0.2 now.
  const { system, dataDir, logPath } = ctx;
  ctx.dataDir = join(ctx.work, "data-deb");
  ctx.logPath = join(ctx.dataDir, LOG_FILE);
  mkdirSync(ctx.dataDir);
  ctx.system = {
    ...system,
    start: (inner, env) => {
      const child = spawn(program, [], { env, cwd: inner.work, stdio: "ignore" });
      child.on("error", () => {});
      return child;
    },
    runsHere: (_inner, record) => record.path === program,
  };
  try {
    const app = await launch(ctx, "good", OLD);
    const offer = await until(
      () => linesOf(logLines(ctx, app.offset), "a newer version is available")[0],
      CHECK_LIMIT_MS,
    );
    check(
      ctx,
      "deb: the check offers 0.0.2 with the action OpenPage(DebPackage)",
      field(offer, "version") === NEW && (offer ?? "").includes("reason: DebPackage"),
      offer,
    );
    await sleep(3_000);
    check(
      ctx,
      "deb: the app downloads nothing",
      !newRequests(ctx, app).some((path) => path.startsWith("/files/")),
    );
    await stop(app, "deb");
  } finally {
    Object.assign(ctx, { system, dataDir, logPath });
  }
}

async function runTest(options) {
  const buildFile = join(options.work, "build.json");
  if (!existsSync(buildFile)) {
    usage(`no ${buildFile}: run the command build first`);
  }
  const build = JSON.parse(readFileSync(buildFile, "utf8"));
  const name = systemOf().name;
  if (build.system !== name) {
    fail(`the build is for ${build.system}, this machine is ${name}`);
  }
  // On an elevated Windows machine 0.0.2 opens `.dev-data/` of the tree that
  // built it, and the script checks and removes only `.dev-data/` of this
  // tree: so both must be the same tree.
  if (!build.root || !samePath(build.root, root)) {
    fail(
      `the build was made in ${build.root ?? "another checkout"}, this checkout is ${root}: run build and run in the same checkout`,
    );
  }
  if (name === "windows" && !inCi() && !options.here) {
    console.error(
      "update-smoke: on Windows the test installs the app in its default per-user folder. It runs only on a CI runner, or with --on-this-machine on a machine where you do not use the app.",
    );
    process.exit(2);
  }
  if (options.deb && (name !== "linux" || !inCi())) {
    console.error("update-smoke: --deb runs only on a Linux CI runner");
    process.exit(2);
  }
  // realpath: no link in the path (the place rule refuses a link, also
  // /var on macOS), and the app logs the path that it gets.
  const work = realpathSync.native(mkdtempSync(join(tmpdir(), "aichatrooms-update-smoke-")));
  const ctx = {
    build,
    work,
    workBuild: options.work,
    files: join(options.work, "www", "files"),
    dataDir: join(work, "data"),
    home: join(work, "home"),
    runtimeDir: join(work, "runtime"),
    requests: [],
    manifests: {},
    tracked: [],
    passed: [],
    gaps: [],
    system: { macos, windows, linux }[name],
  };
  if (name === "windows" && windowsElevated()) {
    // A Windows runner of GitHub runs each step with an elevated
    // administrator token, with UAC off. The elevated installer then starts
    // the new app with the token of the desktop shell and the environment
    // of the user profile (nsis_tauri_utils::RunAsUser), so the new app
    // gets no variable of the test. A debug build with no
    // AICHATROOMS_DATA_DIR uses `.dev-data/` of its source tree
    // (src-tauri/src/data_dir.rs). So here the test data directory is that
    // folder: 0.0.1 gets it from the variable, 0.0.2 from the rule of a
    // debug build. A user with UAC on is not elevated: the installer then
    // starts the new app with ShellExecuteW and the environment of the old
    // app. This test does not cover that path.
    ctx.dataDir = join(root, ".dev-data");
    if (existsSync(ctx.dataDir)) {
      fail(`${ctx.dataDir} exists: the test does not use a data directory that is there`);
    }
    ctx.ownDataDir = ctx.dataDir;
    ctx.newVersionHasNoVariables = true;
    say(
      `this process is elevated: the data directory is ${ctx.dataDir}, the debug data directory of the source tree`,
    );
  }
  if (name === "windows") {
    windows.preflight();
  }
  if (name === "macos") {
    const there = macLibraryPaths().filter((path) => existsSync(path));
    if (there.length > 0) {
      fail(
        `files of the test identifier are there from an earlier run: ${there.join(", ")}. Remove them, then run again.`,
      );
    }
  }
  ctx.logPath = join(ctx.dataDir, LOG_FILE);
  for (const folder of [ctx.dataDir, ctx.home]) {
    mkdirSync(folder);
  }
  mkdirSync(ctx.runtimeDir, { mode: 0o700 });
  say(`temporary folder ${work}`);

  let server;
  const cleanUp = () => {
    for (const record of ctx.tracked) {
      forceEnd(record);
    }
    server?.close();
    server?.closeAllConnections?.();
    if (ctx.screen && ctx.screen.exitCode === null) {
      ctx.screen.kill();
    }
    if (ctx.debPackage) {
      spawnSync("sudo", ["-n", "apt-get", "remove", "-y", ctx.debPackage], {
        stdio: "inherit",
        timeout: 300_000,
      });
      ctx.debPackage = undefined;
    }
    try {
      ctx.system.uninstall(ctx);
    } catch (error) {
      console.error(`update-smoke: the uninstall failed: ${error.message}`);
    }
    if (name === "macos") {
      // Each of these was not there at the start (see above), so this run
      // made it. Only these paths of the test identifier.
      for (const path of macLibraryPaths().filter((one) => existsSync(one))) {
        say(`remove ${path} (made by the app of this run)`);
        rmSync(path, { recursive: true, force: true });
      }
    }
    if (options.keep) {
      say(`the temporary folder stays at ${work}`);
    } else {
      rmSync(work, { recursive: true, force: true, maxRetries: 5 });
      if (ctx.ownDataDir) {
        rmSync(ctx.ownDataDir, { recursive: true, force: true, maxRetries: 5 });
      }
    }
  };
  const overall = setTimeout(() => {
    console.error(`update-smoke: FAIL: the test took more than ${RUN_LIMIT_MS / 60_000} minutes`);
    printLogTail(ctx);
    cleanUp();
    process.exit(1);
  }, RUN_LIMIT_MS);
  onSignalCleanUp = () => {
    printLogTail(ctx);
    cleanUp();
  };

  const started = Date.now();
  try {
    server = await startServer(ctx);
    ctx.base = `http://127.0.0.1:${server.address().port}`;
    const manifest = (version, file, signature) => ({
      version,
      notes: "The update smoke test.",
      pub_date: "2026-12-30T00:00:00Z",
      platforms: { [systemOf().key]: { url: `${ctx.base}/files/${file}`, signature } },
    });
    ctx.manifests = {
      older: manifest(OLDER, build.old.file, build.signatures.older),
      badsig: manifest(NEW, build.new.file, build.signatures.badsig),
      good: manifest(NEW, build.new.file, build.signatures.good),
    };
    if (name === "linux") {
      startScreen(ctx);
      const display = await until(() => ctx.display, SHORT_LIMIT_MS);
      if (display === undefined) {
        fail("Xvfb did not start");
      }
    }
    ctx.system.install(ctx);
    check(ctx, "the installed app is 0.0.1", ctx.system.version(ctx) === OLD);
    await caseOlder(ctx);
    await caseBadSignature(ctx);
    await caseUpdate(ctx);
    await caseQuit(ctx);
    if (options.deb) {
      await caseDeb(ctx);
    }
    say(
      `PASS: ${ctx.passed.length} checks pass, ${ctx.gaps.length} not tested or not proven, in ${Math.round((Date.now() - started) / 1000)} s`,
    );
    for (const gap of ctx.gaps) {
      say(`  ${gap}`);
      if (process.env.GITHUB_ACTIONS === "true") {
        console.log(`::notice title=update smoke test::${gap}`);
      }
    }
  } catch (error) {
    if (!(error instanceof SmokeFailure)) {
      console.error(`update-smoke: FAIL: ${error.stack ?? error}`);
      process.exitCode = 1;
    }
    printLogTail(ctx);
  } finally {
    clearTimeout(overall);
    onSignalCleanUp = undefined;
    cleanUp();
  }
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  // Control-C, a stop of the job or a lost terminal: write Cargo.toml and
  // Cargo.lock back, and end what the test started. A SIGKILL leaves them as
  // they are: the next build then refuses to run (checkCargoVersions).
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    process.on(signal, () => {
      console.error(`update-smoke: stopped by ${signal}`);
      try {
        onSignalCleanUp?.();
      } finally {
        restoreCargo?.();
        process.exit(1);
      }
    });
  }
  try {
    if (options.command === "build") {
      await build(options);
    } else {
      await runTest(options);
    }
  } catch (error) {
    if (!(error instanceof SmokeFailure)) {
      console.error(`update-smoke: FAIL: ${error.stack ?? error}`);
    }
    process.exitCode = 1;
  }
}

// Only when node runs this file: a test imports the helpers above.
if (
  process.argv[1] !== undefined &&
  import.meta.url === pathToFileURL(resolve(process.argv[1])).href
) {
  await main();
}
