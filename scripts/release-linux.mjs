// The release build of Linux (docs/design-m4.md, section 11.5).
//
// Usage: `pnpm release:linux`. Linux on x64 only.
//
// The script:
//
// 1. Downloads the tools that make an AppImage, and refuses a file whose
//    SHA-256 differs from the value below. Tauri downloads four of them by
//    itself. It checks the hash of only one (the GStreamer plugin), and takes
//    another one from a release that changes. So the script puts the checked
//    files in the tool cache of Tauri first, and Tauri then downloads nothing.
// 2. Writes the notices file of the third-party code for x64
//    (scripts/third-party-notices.mjs, #605), and runs
//    `tauri build --bundles deb,appimage` for x64 with the overlay that puts
//    the file in the resources of both packages.
// 3. Removes the libraries in PRUNE from the AppDir that Tauri leaves next to
//    the AppImage, and the files that the app does not need (UNUSED_FOLDERS,
//    the files of LOADERS that gdk-pixbuf cannot load), checks that the AppDir
//    holds the library of the tray (TRAY_LIBRARY), adds the notices of the
//    files of other projects in the AppDir to its notices file
//    (scripts/appimage-notices.mjs, #607), and packs the AppImage again with
//    the checked tool and the checked runtime.
// 4. Makes the source archive of the GPL and LGPL code in the AppImage
//    (scripts/appimage-sources.mjs, #619) in SOURCES_FOLDER, with the name
//    that the notices give. The release holds it next to the AppImage.
//
// The tray of remote access (docs/design-phone.md, section 13.1; phone issue
// 2.3) loads `libayatana-appindicator3` at run time. Because the app crate
// has the Tauri feature `tray-icon`, `tauri build` finds the library with
// pkg-config (the package libayatana-appindicator3-dev of the build machine),
// adds `libayatana-appindicator3-1` to the dependencies of the Debian package,
// and copies the library into the AppDir; linuxdeploy then copies the
// libraries that it needs. The smoke test checks both packages
// (scripts/release-smoke-linux.mjs).
//
// Why step 3 (a lesson of the earlier app of the owner, vibe-code #331):
// linuxdeploy copies each library of the program that is not on the exclude
// list of AppImage. The client libraries of Wayland are not on that list, so
// the AppImage gets the copy of the build machine. The graphics driver always
// comes from the system of the user. On a system with a newer Mesa, the old
// Wayland libraries and the new driver do not work together: WebKit stops and
// the window stays white, while the process runs on. Each system that runs a
// GTK 3 app has these libraries, and a newer copy also serves an older
// program. `libwayland-server` stays: it is not a part of that problem, and a
// system with GTK 3 can lack it.
//
// To update a tool, change its URL and its SHA-256 together. After an update
// of the Tauri CLI, compare the tool paths with `prepare_tools` in
// crates/tauri-bundler/src/bundle/linux/appimage/linuxdeploy.rs: a file at a
// path that Tauri does not read has no effect. `checkCache` fails the build
// when Tauri downloaded a tool of its own.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { writeAppImageNotices } from "./appimage-notices.mjs";
import { writeSourceArchive } from "./appimage-sources.mjs";

const TARGET = "x86_64-unknown-linux-gnu";
const DOWNLOAD_LIMIT_MS = 120_000;
const DOWNLOAD_TRIES = 3;

// The libraries that must agree with the graphics driver of the system.
const PRUNE = ["libwayland-client.so", "libwayland-cursor.so", "libwayland-egl.so"];

// The folders of the AppDir that the app does not need (#607). The GTK
// plugin of linuxdeploy copies the whole folder of the GObject typelibs of
// the build machine. Only libgirepository reads a typelib (for a language
// binding), and the AppImage holds no libgirepository: no library of the
// app links it. The files of these folders thus have no use, and some of
// them come from packages with a GPL licence.
const UNUSED_FOLDERS = ["usr/lib/girepository-1.0"];

// The folder of the gdk-pixbuf loaders. The plugin copies it whole, so it
// can hold a file that gdk-pixbuf cannot load (io-wmf.a, a static archive of
// libwmf-dev): gdk-pixbuf loads only a shared object (*.so).
const LOADERS = "usr/lib/gdk-pixbuf-2.0/2.10.0/loaders";

// The folder of the source archive (step 4), next to the folder of the
// AppImage. The release workflow takes the one file of this folder.
const SOURCES_FOLDER = join("src-tauri", "target", TARGET, "release", "bundle", "appimage-sources");

// The library of the tray that the AppImage must hold (see the header).
const TRAY_LIBRARY = "libayatana-appindicator3.so.1";

// `path` is in the tool cache. The first four are the paths of Tauri
// (tauri-cli 2.13.0).
const TOOLS = {
  appRun: {
    path: "AppRun-x86_64",
    url: "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64",
    sha256: "f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f",
  },
  linuxdeploy: {
    path: "linuxdeploy-07333c6-x86_64/linuxdeploy-07333c6-x86_64.AppImage",
    url: "https://github.com/tauri-apps/binary-releases/releases/download/linuxdeploy-07333c6/linuxdeploy-x86_64.AppImage",
    sha256: "36a2d7e274d12e1050d0e9ecfe11d339ed54720b2bec464c286d53f8b07f5c62",
  },
  // Tauri takes the release "continuous", which changes. This is a release
  // with a version.
  appImagePlugin: {
    path: "linuxdeploy-plugin-appimage-x86_64/linuxdeploy-plugin-appimage.AppImage",
    url: "https://github.com/linuxdeploy/linuxdeploy-plugin-appimage/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-appimage-x86_64.AppImage",
    sha256: "992d502a248e14ab185448ddf6f6e7d25558cb84d4623c354c3af350c25fccb3",
  },
  // A part of the Debian package. The app does not use it: it has no
  // `asset://` protocol.
  gstreamerPlugin: {
    path: "gstreamer-1.0/x86_64/libgsttauriasset.so",
    url: "https://github.com/tauri-apps/tauri-gstreamer-plugin/releases/download/gst-plugin-tauri-v0.0.2/libgsttauriasset-x86_64.so",
    sha256: "7e94585bd146e20022df4fee574f10967840bae9ded3b5099a13b182cdb0d2f8",
  },
  appImageTool: {
    path: "aichatrooms/appimagetool-1.9.1-x86_64.AppImage",
    url: "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage",
    sha256: "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0",
  },
  // The first bytes of the AppImage: the program that mounts the image. It is
  // a static program and needs no libfuse of the system.
  runtime: {
    path: "aichatrooms/runtime-20251108-x86_64",
    url: "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64",
    sha256: "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
  },
};

const root = fileURLToPath(new URL("..", import.meta.url));

function fail(message) {
  console.error(`release-linux: FAIL: ${message}`);
  process.exit(1);
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { stdio: "inherit", cwd: root, ...options });
  if (result.error || result.status !== 0) {
    fail(`${command} failed (${result.error?.message ?? `status ${result.status}`})`);
  }
}

function sha256(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

// The folder of `tools_directory` of the Tauri bundler.
function toolCache() {
  const cache = process.env.XDG_CACHE_HOME;
  return join(cache?.startsWith("/") ? cache : join(homedir(), ".cache"), "tauri");
}

async function download(url) {
  let last;
  for (let attempt = 1; attempt <= DOWNLOAD_TRIES; attempt += 1) {
    try {
      const response = await fetch(url, { signal: AbortSignal.timeout(DOWNLOAD_LIMIT_MS) });
      if (!response.ok) {
        throw new Error(`HTTP ${response.status}`);
      }
      return Buffer.from(await response.arrayBuffer());
    } catch (error) {
      last = error;
      console.error(`release-linux: try ${attempt} of ${url}: ${error.message}`);
    }
  }
  return fail(`cannot download ${url}: ${last.message}`);
}

async function getTool(cache, tool) {
  const file = join(cache, tool.path);
  if (!existsSync(file) || sha256(readFileSync(file)) !== tool.sha256) {
    const bytes = await download(tool.url);
    const actual = sha256(bytes);
    if (actual !== tool.sha256) {
      fail(`${tool.url} has the SHA-256 ${actual}, not ${tool.sha256}`);
    }
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, bytes);
  }
  chmodSync(file, 0o755);
  console.log(`release-linux: tool ${tool.path}, SHA-256 ${tool.sha256}`);
  return file;
}

function filesIn(folder) {
  return readdirSync(folder, { recursive: true, withFileTypes: true })
    .filter((entry) => !entry.isDirectory())
    .map((entry) => relative(folder, join(entry.parentPath, entry.name)));
}

// Tauri must use the checked tools: a new file in the cache is a tool that it
// downloaded with no check, and a changed file is a tool that it replaced.
function checkCache(cache, before) {
  const added = filesIn(cache).filter((file) => !before.includes(file));
  if (added.length > 0) {
    fail(`Tauri downloaded tools with no check of their hash: ${added.join(", ")}`);
  }
  for (const tool of Object.values(TOOLS)) {
    if (sha256(readFileSync(join(cache, tool.path))) !== tool.sha256) {
      fail(`the build changed the tool ${tool.path}`);
    }
  }
}

function only(folder, pattern, what) {
  const names = existsSync(folder) ? readdirSync(folder).filter((name) => pattern.test(name)) : [];
  if (names.length !== 1) {
    fail(`expected one ${what} in ${folder}, found ${names.length}: ${names.join(", ")}`);
  }
  return join(folder, names[0]);
}

async function main() {
  if (process.platform !== "linux" || process.arch !== "x64") {
    console.error("release-linux: this build runs on Linux on x64 only");
    process.exit(2);
  }
  const cache = toolCache();
  for (const tool of Object.values(TOOLS)) {
    await getTool(cache, tool);
  }
  const runtime = join(cache, TOOLS.runtime.path);
  const before = filesIn(cache);

  run("node", [join("scripts", "third-party-notices.mjs"), "--target", TARGET]);
  run(
    "pnpm",
    [
      "exec",
      "tauri",
      "build",
      "--bundles",
      "deb,appimage",
      "--target",
      TARGET,
      "--config",
      join("src-tauri", "tauri.notices.conf.json"),
      "--",
      "--locked",
    ],
    {
      // The first pack of Tauri also takes the checked runtime.
      env: { ...process.env, LDAI_RUNTIME_FILE: runtime },
    },
  );
  checkCache(cache, before);

  const folder = join(root, "src-tauri", "target", TARGET, "release", "bundle", "appimage");
  const appImage = only(folder, /\.AppImage$/, "AppImage");
  const appDir = only(folder, /\.AppDir$/, "AppDir");
  const libraries = join(appDir, "usr", "lib");
  const pruned = readdirSync(libraries).filter((name) =>
    PRUNE.some((prefix) => name.startsWith(prefix)),
  );
  // With none, the build changed and the rule above needs a new look.
  if (pruned.length === 0) {
    fail(`${libraries} has none of ${PRUNE.join(", ")}`);
  }
  for (const name of pruned) {
    rmSync(join(libraries, name));
  }
  console.log(`release-linux: removed ${pruned.join(", ")}`);
  // The files that the app does not need (see UNUSED_FOLDERS and LOADERS).
  // With no such folder, the build changed and the rule needs a new look.
  for (const folder of UNUSED_FOLDERS) {
    if (!existsSync(join(appDir, folder))) fail(`the AppDir has no ${folder}`);
    rmSync(join(appDir, folder), { recursive: true });
    console.log(`release-linux: removed ${folder}`);
  }
  if (!existsSync(join(appDir, LOADERS))) fail(`the AppDir has no ${LOADERS}`);
  for (const name of readdirSync(join(appDir, LOADERS))) {
    if (!name.endsWith(".so")) {
      rmSync(join(appDir, LOADERS, name), { recursive: true });
      console.log(`release-linux: removed ${LOADERS}/${name}: gdk-pixbuf cannot load it`);
    }
  }
  // With no library of the tray, the tray of remote access is not made on a
  // system that lacks it, and a close only minimizes the window.
  if (!existsSync(join(libraries, TRAY_LIBRARY))) {
    fail(`${libraries} has no ${TRAY_LIBRARY}: the tray of remote access needs it`);
  }
  console.log(`release-linux: the AppDir holds ${TRAY_LIBRARY}`);
  // The notices of the system libraries in the AppImage (#607). The Debian
  // package keeps the notices file with no such section.
  const config = JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"));
  let notices;
  try {
    notices = writeAppImageNotices({
      appDir,
      productName: config.productName,
      log: (line) => console.log(`release-linux: ${line}`),
      warn: (line) => {
        console.log(`release-linux: WARNING: ${line}`);
        if (process.env.GITHUB_ACTIONS === "true") {
          console.log(`::warning title=AppImage notices::${line}`);
        }
      },
    });
  } catch (error) {
    fail(error.message);
  }

  const packed = `${appImage}.new`;
  run(
    join(cache, TOOLS.appImageTool.path),
    ["--no-appstream", "--comp", "zstd", "--runtime-file", runtime, appDir, packed],
    { env: { ...process.env, ARCH: "x86_64", APPIMAGE_EXTRACT_AND_RUN: "1" } },
  );
  chmodSync(packed, 0o755);
  renameSync(packed, appImage);
  console.log(`release-linux: packed ${appImage}`);

  // The source archive that the notices name (#619).
  const sources = join(root, SOURCES_FOLDER);
  rmSync(sources, { recursive: true, force: true });
  try {
    await writeSourceArchive({
      entries: notices.entries,
      product: config.productName,
      version: notices.version,
      out: join(sources, notices.sourceArchive),
      log: (line) => console.log(`release-linux: ${line}`),
    });
  } catch (error) {
    fail(error.message);
  }
}

await main();
