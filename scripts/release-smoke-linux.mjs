// The smoke test of the Linux packages (docs/design-m4.md, section 11.5).
// It is the Linux form of scripts/release-smoke.mjs. The release workflow
// runs it on the files that the user downloads: on the runner, and in
// containers of several distributions
// (scripts/release-smoke-linux-containers.mjs).
//
// Usage: `node scripts/release-smoke-linux.mjs --version <version> --out <folder>
//   [--fuse] [--sources <source archive>] [--keep] [--on-this-machine]
//   <path of the .deb or the .AppImage>`.
//
// It needs Xvfb. For a .deb, it needs root and apt: it installs and removes
// the package. The script thus runs only when `GITHUB_ACTIONS` or `CI` is
// `true`, or with `--on-this-machine`. Do not run it with a .deb on a machine
// where you use the app.
//
// For a .deb, the script first checks the fields and the files of the
// package, installs it with `apt-get install`, and checks that each library
// of the program is found, and that the dynamic loader finds the library of
// the tray (TRAY_LIBRARY; the app loads it at run time, so `ldd` of the
// program does not list it). At the end it removes the package, and checks
// that its files are gone. For an .AppImage, the image must hold the library
// of the tray, and each library that it needs must be found, in the image or
// in the system (docs/design-phone.md, section 13.1; phone issue 2.3). With
// `--sources`, the script also unpacks the source archive of the release, and
// checks it against the notices in the image (#619, checkSourceArchive of
// scripts/appimage-sources.mjs): one source package with a valid .dsc file
// for each package of the classes gpl-library and lgpl, each file with its
// SHA-256, and the pinned runtime sources. An .AppImage starts as it is: with `--fuse` through a
// mount, as for a user, else unpacked in a temporary folder
// (APPIMAGE_EXTRACT_AND_RUN=1), because a container has no FUSE.
//
// Then the script starts the app two times, on a virtual screen of its own.
// Each start has a new temporary data directory and a throwaway HOME, and no
// variable of this process. No real CLI and no real login shell runs: the
// override variable of each CLI of the built-in catalog
// (`AICHATROOMS_CLI_<EXECUTABLE NAME>`) and SHELL name stand-in scripts, which
// only write down the environment that they get. Each start:
//
// 1. Waits at most 90 s for the line "the core is ready". The pid of that line
//    must be the process of this start, with the version <version> and the
//    temporary data directory.
// 2. Checks that the watchdog runs, and for an AppImage that it runs from the
//    image.
// 3. Checks the environment that the stand-ins got: each variable has the
//    value that the script gave to the app, and no value names a folder of the
//    image.
//
// The first start (with the login-shell probe) also waits until the window is
// drawn, writes a screenshot to <folder>, and ends the app with SIGTERM. The
// second start (with no probe, so the agents get the environment of the app)
// tests a crash. It gives two processes of the script to the watchdog of the
// app, as an agent and a process of that agent, and ends the core with
// SIGKILL. The watchdog must end the two processes.
//
// After each end, each process of the app must be gone, and the mount of the
// image too. The folder of an unpacked image stays: the AppImage runtime
// 20251108 tries to delete it and does not (its nftw call allows 0 open
// folders, and its C library then does nothing). It is not a fault of the app.
//
// The script signals only a process that it started or that is a descendant
// of it, and only while its pid has the start time that the script read. It
// never finds or stops a process by name.

import { spawn, spawnSync } from "node:child_process";
import {
  accessSync,
  chmodSync,
  closeSync,
  constants,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  realpathSync,
  rmSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";
import {
  checkNoSystemNotices,
  checkSystemNotices,
  copyleftSourcesOfNotices,
} from "./appimage-notices.mjs";
import { checkSourceArchive, unpackSourceArchive } from "./appimage-sources.mjs";
import { checkNoticesFile, NOTICES_FILE } from "./third-party-notices.mjs";

const INSTALL_LIMIT_MS = 300_000;
const READY_LIMIT_MS = 90_000;
// The library of the tray of remote access, and the package of the
// distribution that has it (docs/design-phone.md, section 13.1). The app
// loads it at run time, only when remote access is on: the starts of this
// test have remote access off, so they show no tray.
const TRAY_LIBRARY = "libayatana-appindicator3.so.1";
const TRAY_PACKAGE = "libayatana-appindicator3-1";
const RECORD_LIMIT_MS = 30_000;
const DRAW_LIMIT_MS = 60_000;
const STOP_LIMIT_MS = 30_000;
const OVERALL_LIMIT_MS = 600_000;
const POLL_MS = 250;
const LOG_FILE = join("logs", "aichatrooms.log");
const PACKAGE = "ai-chatrooms";
const SCREEN = { width: 1280, height: 860 };
// The first page has more than 1000 colours, most of them from the edges of
// the text. A window that is not drawn has one or two, and a page with no text
// (a system with no font) had 117.
const DRAWN_COLOURS = 500;
// The exit code of an app that ended through its shutdown after SIGTERM
// (tests/core_startup.rs).
const SIGTERM_STATUS = "status 143";
// The messages of a WebKit that cannot use the graphics driver.
const WEBKIT_ABORT = /EGL_BAD_|Aborting|cannot open shared object file/;
// A shell sets these variables itself.
const SHELL_VARIABLES = new Set(["_", "SHLVL", "PWD", "OLDPWD"]);

const root = fileURLToPath(new URL("..", import.meta.url));

class SmokeFailure extends Error {}

function fail(message) {
  console.error(`release-smoke-linux: FAIL: ${message}`);
  process.exitCode = 1;
  throw new SmokeFailure(message);
}

function say(message) {
  console.log(`release-smoke-linux: ${message}`);
}

function sleep(ms) {
  return new Promise((done) => setTimeout(done, ms));
}

// Waits until `test` gives a value that is not undefined.
async function until(test, limitMs) {
  const end = Date.now() + limitMs;
  for (;;) {
    const value = test();
    if (value !== undefined || Date.now() >= end) {
      return value;
    }
    await sleep(POLL_MS);
  }
}

function usage(message) {
  console.error(`release-smoke-linux: ${message}`);
  console.error(
    "usage: node scripts/release-smoke-linux.mjs --version <version> --out <folder> [--fuse] [--sources <source archive>] [--keep] [--on-this-machine] <.deb or .AppImage>",
  );
  process.exit(2);
}

function parseArgs(argv) {
  const options = { fuse: false, keep: false, onThisMachine: false };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--") {
      // pnpm can pass the separator on.
    } else if (arg === "--version" || arg === "--out" || arg === "--sources") {
      options[arg.slice(2)] = argv[i + 1];
      i += 1;
    } else if (arg === "--fuse") {
      options.fuse = true;
    } else if (arg === "--keep") {
      options.keep = true;
    } else if (arg === "--on-this-machine") {
      options.onThisMachine = true;
    } else if (arg.startsWith("--")) {
      usage(`unknown option ${arg}`);
    } else if (options.file === undefined) {
      options.file = arg;
    } else {
      usage("give one file only");
    }
  }
  if (!options.version || !options.out || !options.file) {
    usage("give --version, --out and one file");
  }
  if (!/\.(deb|AppImage)$/.test(options.file) || !existsSync(options.file)) {
    usage(`no .deb or .AppImage at ${options.file}`);
  }
  if (
    options.sources !== undefined &&
    (!options.file.endsWith(".AppImage") ||
      !options.sources.endsWith(".tar") ||
      !existsSync(options.sources))
  ) {
    usage("--sources needs an .AppImage and the .tar file of its source archive");
  }
  return options;
}

function output(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: "utf8", timeout: 30_000, ...options });
  if (result.error || result.status !== 0) {
    fail(
      `${command} ${args.join(" ")} failed (${result.error?.message ?? `status ${result.status}`}): ${result.stderr?.trim()}`,
    );
  }
  return result.stdout.trim();
}

// ---- Processes ----

// The facts of `/proc/<pid>/stat`, or undefined when the process is gone. A
// zombie counts as gone.
function processOf(pid) {
  let stat;
  try {
    stat = readFileSync(`/proc/${pid}/stat`, "utf8");
  } catch {
    return undefined;
  }
  // The name can hold spaces and parentheses: read after the last ")".
  const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
  if (fields[0] === "Z" || fields[0] === "X") {
    return undefined;
  }
  return { pid, parent: Number(fields[1]), ticks: fields[19] };
}

function allProcesses() {
  return readdirSync("/proc")
    .filter((name) => /^\d+$/.test(name))
    .map((name) => processOf(Number(name)))
    .filter((found) => found !== undefined);
}

function descendantsOf(pid) {
  const all = allProcesses();
  const found = [];
  const parents = [pid];
  while (parents.length > 0) {
    const parent = parents.pop();
    for (const child of all.filter((one) => one.parent === parent)) {
      found.push(child);
      parents.push(child.pid);
    }
  }
  return found;
}

function stillRuns(one) {
  return processOf(one.pid)?.ticks === one.ticks;
}

function commandLine(pid) {
  try {
    return readFileSync(`/proc/${pid}/cmdline`, "utf8").split("\0").slice(0, -1);
  } catch {
    return [];
  }
}

function programOf(pid) {
  try {
    return readlinkSync(`/proc/${pid}/exe`);
  } catch {
    return "";
  }
}

function describe(one) {
  return `${one.pid} (${commandLine(one.pid).join(" ").slice(0, 120) || programOf(one.pid)})`;
}

function kill(one) {
  if (stillRuns(one)) {
    console.error(`release-smoke-linux: send SIGKILL to pid ${describe(one)}`);
    try {
      process.kill(one.pid, "SIGKILL");
    } catch (error) {
      console.error(`release-smoke-linux: cannot stop pid ${one.pid}: ${error.message}`);
    }
  }
}

// Sends `signal` to the core of a run, by the rule of the header.
function signalCore(run, signal) {
  if (!stillRuns(run.core)) {
    fail(`the core, pid ${run.core.pid}, ended before the test sent ${signal}`);
  }
  process.kill(run.core.pid, signal);
  say(`sent ${signal} to the core, pid ${run.core.pid}`);
}

function environmentOf(pid) {
  return parseEnvironment(readFileSync(`/proc/${pid}/environ`, "utf8"));
}

function parseEnvironment(text) {
  const env = {};
  for (const entry of text.split("\0")) {
    const equals = entry.indexOf("=");
    if (equals > 0) {
      env[entry.slice(0, equals)] = entry.slice(equals + 1);
    }
  }
  return env;
}

// The start time of a process as the core writes it: `facts` and
// `boot_offset_of` in src-tauri/src/process/platform/unix.rs.
function startTimeOfTheCore(one) {
  const ticksPerSecond = BigInt(output("getconf", ["CLK_TCK"]));
  const bootId = readFileSync("/proc/sys/kernel/random/boot_id", "utf8");
  const offset = BigInt(`0x${bootId.slice(0, 8)}`) * 1_000_000_000n;
  return (BigInt(one.ticks) * 1_000_000n) / ticksPerSecond + offset;
}

// ---- The app log (scripts/release-smoke-windows.mjs has the same rules) ----

function readText(path) {
  try {
    return readFileSync(path, "utf8");
  } catch (error) {
    if (error.code === "ENOENT") {
      return "";
    }
    throw error;
  }
}

function lineOf(log, message) {
  return log
    .split("\n")
    .find((line) => line.includes(`: ${message} `) || line.endsWith(`: ${message}`));
}

function fieldOf(log, message, field) {
  const line = lineOf(log, message);
  const match = line && new RegExp(`\\s${field}=("(?:[^"\\\\]|\\\\.)*"|\\S+)`).exec(line);
  if (!match) {
    return undefined;
  }
  const value = match[1];
  return value.startsWith('"') ? value.slice(1, -1).replace(/\\(.)/g, "$1") : value;
}

// ---- The screen ----

function startScreen(folder) {
  mkdirSync(folder);
  const screen = spawn(
    "Xvfb",
    [
      "-displayfd",
      "3",
      "-screen",
      "0",
      `${SCREEN.width}x${SCREEN.height}x24`,
      "-nolisten",
      "tcp",
      "-fbdir",
      folder,
    ],
    { stdio: ["ignore", "ignore", "ignore", "pipe"] },
  );
  const state = { process: screen, file: join(folder, "Xvfb_screen0"), display: undefined };
  screen.on("error", (error) => {
    state.error = error;
  });
  let text = "";
  screen.stdio[3].on("data", (chunk) => {
    text += chunk;
    if (text.includes("\n")) {
      state.display = `:${text.trim()}`;
    }
  });
  return state;
}

// The picture of the screen. Xvfb keeps it in a file in the format of xwd:
// a header of 32-bit words (big endian), a colour table, then the lines.
function readScreen(file) {
  const bytes = readFileSync(file);
  const word = (index) => bytes.readUInt32BE(index * 4);
  const [headerSize, width, height, byteOrder] = [word(0), word(4), word(5), word(7)];
  const [bitsPerPixel, bytesPerLine, colours] = [word(11), word(12), word(19)];
  if (bitsPerPixel !== 32 || byteOrder !== 0) {
    fail(`the screen has ${bitsPerPixel} bits for each pixel and the byte order ${byteOrder}`);
  }
  const start = headerSize + colours * 12;
  const rgb = Buffer.alloc(width * height * 3);
  const counts = new Map();
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const from = start + y * bytesPerLine + x * 4;
      const to = (y * width + x) * 3;
      rgb[to] = bytes[from + 2];
      rgb[to + 1] = bytes[from + 1];
      rgb[to + 2] = bytes[from];
      const colour = rgb.readUIntBE(to, 3);
      counts.set(colour, (counts.get(colour) ?? 0) + 1);
    }
  }
  return { width, height, rgb, colours: counts.size };
}

function crc32(bytes) {
  let crc = ~0;
  for (const byte of bytes) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = crc & 1 ? (crc >>> 1) ^ 0xedb88320 : crc >>> 1;
    }
  }
  return ~crc >>> 0;
}

function writePng(file, { width, height, rgb }) {
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const length = Buffer.alloc(4);
    length.writeUInt32BE(data.length);
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(crc32(body));
    return Buffer.concat([length, body, crc]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  // 8 bits for each colour, RGB.
  header.set([8, 2, 0, 0, 0], 8);
  const lines = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y += 1) {
    rgb.copy(lines, y * (width * 3 + 1) + 1, y * width * 3, (y + 1) * width * 3);
  }
  writeFileSync(
    file,
    Buffer.concat([
      Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      chunk("IHDR", header),
      chunk("IDAT", deflateSync(lines)),
      chunk("IEND", Buffer.alloc(0)),
    ]),
  );
}

// ---- The package ----

function checkPackage(file, version) {
  const field = (name) => output("dpkg-deb", ["--field", file, name]);
  const expected = { Package: PACKAGE, Version: version, Architecture: "amd64", Recommends: "git" };
  for (const [name, value] of Object.entries(expected)) {
    if (field(name) !== value) {
      fail(`the package has ${name}: ${field(name)}, not ${value}`);
    }
  }
  const depends = field("Depends").split(/,\s*/);
  for (const name of ["libwebkit2gtk-4.1-0", "libgtk-3-0", TRAY_PACKAGE, "libc6 (>= 2.35)"]) {
    if (!depends.includes(name)) {
      fail(`the package does not depend on ${name}: ${depends.join(", ")}`);
    }
  }
  say(`the package: ${PACKAGE} ${version}, depends on ${depends.join(", ")}, recommends git`);
}

function apt(args) {
  const result = spawnSync("apt-get", args, {
    encoding: "utf8",
    timeout: INSTALL_LIMIT_MS,
    env: { ...process.env, DEBIAN_FRONTEND: "noninteractive" },
  });
  if (result.error || result.status !== 0) {
    console.error(`${result.stdout?.slice(-2000)}${result.stderr?.slice(-2000)}`);
    fail(`apt-get ${args[0]} failed (${result.error?.message ?? `status ${result.status}`})`);
  }
}

// Installs the package and returns the files that it owns.
function install(file) {
  apt(["install", "-y", file]);
  const files = output("dpkg", ["--listfiles", PACKAGE])
    .split("\n")
    .filter((path) => existsSync(path) && !readdirable(path));
  const programs = files.filter((path) => path.startsWith("/usr/bin/"));
  if (programs.length !== 1) {
    fail(`the package must have one program in /usr/bin: ${programs.join(", ")}`);
  }
  const program = programs[0];
  const missing = output("ldd", [program])
    .split("\n")
    .filter((line) => line.includes("not found"));
  if (missing.length > 0) {
    fail(`the dependencies of the package lack a library: ${missing.join("; ")}`);
  }
  checkTrayLibrary();

  const desktops = files.filter((path) => path.endsWith(".desktop"));
  if (desktops.length !== 1 || !desktops[0].startsWith("/usr/share/applications/")) {
    fail(`the package must have one desktop file: ${desktops.join(", ")}`);
  }
  const desktop = readFileSync(desktops[0], "utf8");
  const entry = (name) => new RegExp(`^${name}=(.*)$`, "m").exec(desktop)?.[1];
  const config = JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"));
  if (entry("Name") !== config.productName || `/usr/bin/${entry("Exec")}` !== program) {
    fail(`the desktop file has the wrong name or program:\n${desktop}`);
  }
  const icons = files.filter(
    (path) =>
      path.startsWith("/usr/share/icons/hicolor/") && path.endsWith(`/${entry("Icon")}.png`),
  );
  if (icons.length < 3) {
    fail(`the package has ${icons.length} icons with the name ${entry("Icon")}`);
  }
  // The notices of the third-party code (#605): a resource of the package.
  const notices = join("/usr/lib", config.productName, NOTICES_FILE);
  const noticesError =
    checkNoticesFile(notices) ?? checkNoSystemNotices(readFileSync(notices, "utf8"));
  if (noticesError !== undefined) {
    fail(noticesError);
  }
  say(`installed ${program}, "${desktops[0]}" and ${icons.length} icons; no library is missing`);
  return { program, files };
}

// The dynamic loader of the system finds the library of the tray, and each
// library that it needs. The .deb runs as root, so `ldconfig` is on the path
// of root; the second name is for a path with no /sbin.
function checkTrayLibrary() {
  const result = ["ldconfig", "/sbin/ldconfig"]
    .map((command) => spawnSync(command, ["-p"], { encoding: "utf8" }))
    .find((one) => !one.error && one.status === 0);
  const line = result?.stdout
    .split("\n")
    .find((entry) => entry.trim().startsWith(`${TRAY_LIBRARY} `) && entry.includes("x86-64"));
  const path = line?.split("=>")[1]?.trim();
  if (!path) {
    fail(`the dynamic loader does not find ${TRAY_LIBRARY}: the tray of remote access needs it`);
  }
  checkLibrariesOf(path, {});
  say(`the tray library is ${path}; each library that it needs is found`);
}

// `ldd` of a library finds each library that it needs, with `env`.
function checkLibrariesOf(path, env) {
  const result = spawnSync("ldd", [path], {
    encoding: "utf8",
    env: { PATH: process.env.PATH, ...env },
  });
  if (result.error || result.status !== 0) {
    fail(`ldd ${path} failed (${result.error?.message ?? `status ${result.status}`})`);
  }
  const missing = result.stdout.split("\n").filter((line) => line.includes("not found"));
  if (missing.length > 0) {
    fail(`${path} lacks a library: ${missing.join("; ")}`);
  }
}

function readdirable(path) {
  try {
    readdirSync(path);
    return true;
  } catch {
    return false;
  }
}

function remove(files) {
  apt(["remove", "-y", PACKAGE]);
  const left = files.filter((path) => existsSync(path));
  if (left.length > 0) {
    fail(`these files of the package are left after its removal: ${left.join(", ")}`);
  }
  say(`removed the package: its ${files.length} files are gone`);
}

// ---- One start of the app ----

function writeScript(path, lines) {
  writeFileSync(path, ["#!/bin/sh", ...lines, ""].join("\n"));
  chmodSync(path, 0o755);
}

// The override variable of each CLI of the built-in catalog, as
// `override_variable` in src-tauri/src/cli_env/discover.rs makes it.
function cliOverrides() {
  const catalog = JSON.parse(readFileSync(join(root, "src-tauri", "providers.json"), "utf8"));
  return Object.values(catalog.providers).map(({ executableName }) => ({
    name: executableName,
    variable: `AICHATROOMS_CLI_${executableName.replace(/[^A-Za-z0-9]/g, "_").toUpperCase()}`,
  }));
}

function mounts() {
  return readFileSync("/proc/self/mountinfo", "utf8")
    .split("\n")
    .map((line) => line.split(" ")[4]);
}

function makeEnvironment(work, display, probe) {
  const recordDir = join(work, "records");
  for (const name of ["data", "home", "runtime", "records", "tmp"]) {
    mkdirSync(join(work, name), { recursive: true });
  }
  chmodSync(join(work, "runtime"), 0o700);
  // A record gets its name only when it is complete.
  const record = (kind, command) => [
    `${command} > "${recordDir}/part.$$" && mv "${recordDir}/part.$$" "${recordDir}/${kind}.$$"`,
  ];
  const env = {
    HOME: join(work, "home"),
    PATH: "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    LANG: "C.UTF-8",
    DISPLAY: display,
    XDG_RUNTIME_DIR: join(work, "runtime"),
    AICHATROOMS_DATA_DIR: join(work, "data"),
  };
  for (const cli of cliOverrides()) {
    const path = join(work, `stand-in-${cli.name}`);
    // The status 1: the app then does not use the CLI.
    writeScript(path, [...record(`cli-${cli.name}`, "/usr/bin/env -0"), "exit 1"]);
    env[cli.variable] = path;
  }
  if (probe) {
    // The probe runs `<shell> -l -i -c <command>`.
    env.SHELL = join(work, "stand-in-shell");
    writeScript(env.SHELL, [
      ...record("folder", "pwd"),
      ...record("shell", "/usr/bin/env -0"),
      'exec /bin/sh -c "$4"',
    ]);
    // Lists of the user to which the start script of an AppImage adds its
    // folders. The folders do not exist.
    env.LD_LIBRARY_PATH = "/opt/aichatrooms-smoke/lib";
    env.PYTHONPATH = "/opt/aichatrooms-smoke/python";
    env.XDG_DATA_DIRS = "/usr/local/share:/usr/share";
  } else {
    env.SHELL = "/bin/sh";
    env.AICHATROOMS_NO_LOGIN_SHELL = "1";
  }
  return { env, recordDir };
}

// Checks each record of the stand-ins against the environment `env` that the
// script gave to the app. `image`: the folder of the AppImage.
async function checkRecords(recordDir, env, image, kinds) {
  const complete = () => {
    const names = readdirSync(recordDir).filter((name) => !name.startsWith("part."));
    return kinds.every((kind) => names.some((name) => name.startsWith(`${kind}.`)))
      ? names
      : undefined;
  };
  const names = await until(complete, RECORD_LIMIT_MS);
  if (names === undefined) {
    fail(`no record of each of ${kinds.join(", ")}: ${readdirSync(recordDir).join(", ")}`);
  }
  let checked = 0;
  for (const name of names) {
    const text = readFileSync(join(recordDir, name), "utf8");
    if (image !== undefined && text.includes(image)) {
      fail(`${name} got a folder of the image: ${text.replaceAll("\0", "\n")}`);
    }
    if (name.startsWith("folder.")) {
      continue;
    }
    const got = parseEnvironment(text);
    const wrong = [];
    for (const variable of new Set([...Object.keys(env), ...Object.keys(got)])) {
      const own = variable.startsWith("AICHATROOMS_") && env[variable] === undefined;
      if (!SHELL_VARIABLES.has(variable) && !own && got[variable] !== env[variable]) {
        wrong.push(`${variable}: ${env[variable]} became ${got[variable]}`);
      }
    }
    if (wrong.length > 0) {
      fail(`${name} got another environment than the app: ${wrong.join("; ")}`);
    }
    checked += 1;
  }
  say(`${checked} records of the stand-ins (${kinds.join(", ")}) hold only the start environment`);
}

// Starts the app and waits until the core is ready.
async function start(context, options, probe) {
  const work = mkdtempSync(join(context.work, "run-"));
  const { env, recordDir } = makeEnvironment(work, context.display, probe);
  if (options.file.endsWith(".AppImage") && !options.fuse) {
    env.APPIMAGE_EXTRACT_AND_RUN = "1";
  }
  const outputFile = join(work, "output.log");
  const fd = openSync(outputFile, "w");
  const app = spawn(context.program, [], { env, cwd: work, stdio: ["ignore", fd, fd] });
  closeSync(fd);
  context.outputs.push(outputFile);
  const logPath = join(env.AICHATROOMS_DATA_DIR, LOG_FILE);
  context.outputs.push(logPath);
  let ended;
  app.on("error", (error) => {
    ended = error.message;
  });
  app.on("exit", (code, signal) => {
    ended = signal ?? `status ${code}`;
  });
  const run = { app, env, recordDir, logPath, outputFile, processes: [], end: () => ended };
  context.runs.push(run);
  const ready = await until(
    () => ended ?? fieldOf(readText(logPath), "the core is ready", "pid"),
    READY_LIMIT_MS,
  );
  if (ended !== undefined) {
    fail(`the app ended before the core was ready (${ended})`);
  }
  if (ready === undefined) {
    fail(`no line "the core is ready" in ${READY_LIMIT_MS / 1000} s`);
  }

  // The runtime of an unpacked AppImage is the parent of the app. In each
  // other case the app is the process that this script started.
  const tree = [processOf(app.pid), ...descendantsOf(app.pid)].filter(Boolean);
  run.processes = tree;
  run.core = tree.find((one) => String(one.pid) === ready);
  if (run.core === undefined || (!env.APPIMAGE_EXTRACT_AND_RUN && run.core.pid !== app.pid)) {
    fail(`the ready line has the pid ${ready}, which is not the app that started (${app.pid})`);
  }
  const log = readText(logPath);
  if (fieldOf(log, "the core starts", "pid") !== ready) {
    fail("the start line and the ready line have different pids");
  }
  if (fieldOf(log, "the core starts", "version") !== options.version) {
    fail(`the core has the version ${fieldOf(log, "the core starts", "version")}`);
  }
  if (fieldOf(log, "data directory", "data_dir") !== env.AICHATROOMS_DATA_DIR) {
    fail("the line 'data directory' does not name the temporary data directory");
  }
  say(`the core ${options.version} is ready, pid ${ready}`);

  if (options.file.endsWith(".AppImage")) {
    const inside = environmentOf(run.core.pid);
    run.image = inside.APPDIR;
    // Without these, the check of the records proves nothing.
    if (!run.image || !inside.LD_LIBRARY_PATH?.includes(run.image) || !inside.PYTHONHOME) {
      fail("the AppImage did not change the environment of the app: the test needs a new look");
    }
    if (mounts().includes(run.image) !== options.fuse) {
      fail(`${run.image} is ${options.fuse ? "not " : ""}a mount`);
    }
    const old = readdirSync(join(run.image, "usr", "lib")).filter((name) =>
      /^libwayland-(client|cursor|egl)\./.test(name),
    );
    if (old.length > 0) {
      fail(`the AppImage holds ${old.join(", ")} of the build machine`);
    }
    const config = JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"));
    const notices = join(run.image, "usr", "lib", config.productName, NOTICES_FILE);
    // The AppImage also lists the system packages that it holds, and holds
    // the copyright file of each one (#607).
    const noticesError =
      checkNoticesFile(notices) ??
      checkSystemNotices(readFileSync(notices, "utf8"), (path) =>
        existsSync(join(run.image, path)),
      );
    if (noticesError !== undefined) {
      fail(noticesError);
    }
    // The source archive of the release (#619), one time.
    if (options.sources !== undefined && probe) {
      const text = readFileSync(notices, "utf8");
      const unpacked = join(work, "sources");
      const sourcesError =
        unpackSourceArchive(options.sources, unpacked) ??
        checkSourceArchive({
          noticesText: text,
          folder: unpacked,
          archiveName: basename(options.sources),
          data: JSON.parse(readFileSync(join(root, "scripts", "notices", "system.json"), "utf8")),
        });
      if (sourcesError !== undefined) {
        fail(`the source archive ${basename(options.sources)}: ${sourcesError}`);
      }
      rmSync(unpacked, { recursive: true, force: true });
      const copyleft = copyleftSourcesOfNotices(text).packages;
      const folders = new Set(copyleft.map((entry) => entry.folder));
      say(
        `the source archive ${basename(options.sources)} holds the source of each of the ${copyleft.length} packages of the classes gpl-library and lgpl (${folders.size} source packages) and the runtime sources; each file has the SHA-256 that its .dsc file or its pin gives`,
      );
    }
    // The library of the tray comes with the image: a system with GTK 3 often
    // lacks it. Each library that it needs is in the image or in the system,
    // with the library path of the image.
    const tray = join(run.image, "usr", "lib", TRAY_LIBRARY);
    if (!existsSync(tray)) {
      fail(`the AppImage does not hold ${TRAY_LIBRARY}: the tray of remote access needs it`);
    }
    checkLibrariesOf(tray, { LD_LIBRARY_PATH: inside.LD_LIBRARY_PATH });
    say(`the image holds ${TRAY_LIBRARY}; each library that it needs is found`);
    say(`the image is ${options.fuse ? "mounted" : "unpacked"} at ${run.image}`);
  }
  run.watchdog = tree.find(
    (one) => one.parent === run.core.pid && commandLine(one.pid)[1] === "--watchdog",
  );
  if (run.watchdog === undefined) {
    fail(`the core has no watchdog: ${tree.map(describe).join(", ")}`);
  }
  if (programOf(run.watchdog.pid) !== programOf(run.core.pid)) {
    fail(`the watchdog runs ${programOf(run.watchdog.pid)}, not the program of the core`);
  }

  const clis = cliOverrides().map((cli) => `cli-${cli.name}`);
  const kinds = probe ? ["shell", "folder", ...clis] : clis;
  await checkRecords(recordDir, env, run.image, kinds);
  return run;
}

async function screenshot(context, file) {
  let last;
  let same = 0;
  const drawn = await until(() => {
    const picture = readScreen(context.screenFile);
    // The same picture for some polls: the window is complete.
    same = last?.rgb.equals(picture.rgb) ? same + 1 : 0;
    last = picture;
    return picture.colours >= DRAWN_COLOURS && same >= 8 ? picture : undefined;
  }, DRAW_LIMIT_MS);
  writePng(file, last);
  if (drawn === undefined && last.colours < DRAWN_COLOURS) {
    fail(
      `the screen has ${last.colours} colours: the window has no text or is not drawn (${file})`,
    );
  }
  say(`the window is drawn: ${last.colours} colours, screenshot ${file}`);
}

// Waits until each process of a run is gone, with its mount.
async function checkGone(run, options) {
  let left = [];
  await until(() => {
    left = run.processes.filter(stillRuns);
    return left.length === 0 ? true : undefined;
  }, STOP_LIMIT_MS);
  if (left.length > 0) {
    fail(`these processes still run after the end of the app: ${left.map(describe).join(", ")}`);
  }
  if (run.image !== undefined && options.fuse) {
    const gone = await until(
      () => (mounts().includes(run.image) || existsSync(run.image) ? undefined : true),
      STOP_LIMIT_MS,
    );
    if (gone === undefined) {
      fail(`the mount of the image is left: ${run.image}`);
    }
  }
  say(`the ${run.processes.length} processes of the app are gone`);
}

function checkOutput(run) {
  const line = readText(run.outputFile)
    .split("\n")
    .find((text) => WEBKIT_ABORT.test(text));
  if (line !== undefined) {
    fail(`the output of the app has an error: ${line}`);
  }
}

// The processes that the app started after the first look (the webview).
function refresh(run) {
  const known = new Set(run.processes.map((one) => one.pid));
  run.processes.push(...descendantsOf(run.core.pid).filter((one) => !known.has(one.pid)));
}

async function stopNormally(run, options) {
  refresh(run);
  signalCore(run, "SIGTERM");
  if ((await until(run.end, STOP_LIMIT_MS)) !== SIGTERM_STATUS) {
    fail(`the app did not end with the ${SIGTERM_STATUS} after SIGTERM: ${run.end()}`);
  }
  if (lineOf(readText(run.logPath), "the core stops") === undefined) {
    fail("the log has no line 'the core stops': the app did not end through its shutdown");
  }
  await checkGone(run, options);
}

async function crash(context, run, options) {
  refresh(run);
  // Two processes in sessions of their own, as an agent and the tool command
  // that the core recorded for it.
  const targets = [0, 1].map(() => {
    const child = spawn("sleep", ["300"], { detached: true, stdio: "ignore" });
    const target = { child, facts: processOf(child.pid) };
    context.targets.push(target);
    child.on("exit", (_code, signal) => {
      target.signal = signal;
    });
    return target;
  });
  // `WatchdogEntry::Started` (src-tauri/src/process/watchdog.rs). A start time
  // is larger than a safe integer of JavaScript, so the text is made here.
  const [agent, tool] = targets.map(
    ({ facts }) => `{"pid":${facts.pid},"started_at_us":${startTimeOfTheCore(facts)}}`,
  );
  const entry = `{"entry":"started","id":"smoke","target":{"leader":${agent},"pgid":${targets[0].facts.pid},"recorded_descendants":[${tool}]}}\n`;
  // The pipe from the core to the watchdog, opened one more time.
  const pipe = openSync(`/proc/${run.watchdog.pid}/fd/0`, constants.O_WRONLY);
  writeSync(pipe, entry);
  closeSync(pipe);
  await sleep(1_000);
  if (targets.some((target) => target.signal !== undefined)) {
    fail("the watchdog ended a process while the core runs");
  }

  signalCore(run, "SIGKILL");
  const ended = await until(
    () => (targets.every((target) => target.signal !== undefined) ? true : undefined),
    STOP_LIMIT_MS,
  );
  if (ended === undefined || targets.some((target) => target.signal !== "SIGKILL")) {
    fail("the watchdog did not end the processes of the agent after the crash of the core");
  }
  say("the watchdog ended the two processes of the agent after the crash");
  await checkGone(run, options);
}

// ---- Main ----

async function main() {
  if (process.platform !== "linux") {
    console.error("release-smoke-linux: this test runs on Linux only");
    process.exit(2);
  }
  const options = parseArgs(process.argv.slice(2));
  const inCi = process.env.GITHUB_ACTIONS === "true" || process.env.CI === "true";
  if (!inCi && !options.onThisMachine) {
    console.error(
      "release-smoke-linux: this test is for the release runner: it installs and removes the package of the app (see the header of this script). To run it on this machine, add --on-this-machine.",
    );
    process.exit(2);
  }
  const file = realpathSync(resolve(options.file));
  options.file = file;
  mkdirSync(options.out, { recursive: true });
  const work = realpathSync(mkdtempSync(join(tmpdir(), "aichatrooms-smoke-")));
  const context = { work, outputs: [], runs: [], targets: [] };
  let installed;
  let screen;
  let passed = false;
  say(`file ${file}`);

  const cleanUp = () => {
    for (const run of context.runs) {
      const top = processOf(run.app.pid);
      const all = run.end() === undefined && top ? [top, ...descendantsOf(top.pid)] : [];
      for (const one of [...run.processes, ...all]) {
        kill(one);
      }
    }
    for (const target of context.targets) {
      if (target.signal === undefined && target.facts) {
        kill(target.facts);
      }
    }
    screen?.process.kill();
  };
  const printOutputs = () => {
    for (const path of context.outputs) {
      const lines = readText(path).split("\n").filter(Boolean);
      console.error(`release-smoke-linux: the last lines of ${path}:`);
      for (const line of lines.slice(-40)) {
        console.error(`  ${line}`);
      }
    }
  };
  const overall = setTimeout(() => {
    console.error(
      `release-smoke-linux: FAIL: the test took more than ${OVERALL_LIMIT_MS / 1000} s`,
    );
    cleanUp();
    printOutputs();
    process.exit(1);
  }, OVERALL_LIMIT_MS);

  try {
    if (file.endsWith(".deb")) {
      checkPackage(file, options.version);
      installed = install(file);
      context.program = installed.program;
    } else {
      accessSync(file, constants.X_OK);
      context.program = file;
    }
    screen = startScreen(join(work, "screen"));
    context.screenFile = screen.file;
    context.display = await until(() => screen.error?.message ?? screen.display, 20_000);
    if (!context.display?.startsWith(":")) {
      fail(`Xvfb did not start: ${context.display}`);
    }

    const first = await start(context, options, true);
    const kind = installed ? "deb" : options.fuse ? "appimage-mounted" : "appimage";
    await screenshot(context, join(options.out, `${kind}.png`));
    checkOutput(first);
    await stopNormally(first, options);

    const second = await start(context, options, false);
    await crash(context, second, options);
    checkOutput(second);

    if (installed) {
      remove(installed.files);
    }
    passed = true;
  } catch (error) {
    if (!(error instanceof SmokeFailure)) {
      console.error(`release-smoke-linux: FAIL: ${error.stack ?? error}`);
      process.exitCode = 1;
    }
    cleanUp();
    printOutputs();
  } finally {
    clearTimeout(overall);
    screen?.process.kill();
  }

  if (passed && !options.keep) {
    rmSync(work, { recursive: true, force: true, maxRetries: 5 });
  } else {
    say(`the temporary folder stays at ${work}`);
  }
  if (passed) {
    say("PASS");
  }
}

await main();
