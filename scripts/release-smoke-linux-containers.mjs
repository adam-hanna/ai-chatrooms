// The smoke test of the Linux packages on several distributions
// (docs/design-m4.md, section 11.5).
//
// Usage: `node scripts/release-smoke-linux-containers.mjs --version <version>
//   --out <folder> --deb <file> --appimage <file> [<name> ...]`.
// With names of DISTRIBUTIONS, only these run. It needs docker, on x64.
//
// Each container is a new system: it gets only the packages below, then it
// runs scripts/release-smoke-linux.mjs with the node program of this machine.
// The two files and the repository are mounted read-only. The output and the
// screenshots go to <folder>/<name>/.
//
// - For the .deb, the container gets only Xvfb. apt installs the
//   dependencies of the package, so a missing dependency fails the test.
// - For the .AppImage, the container gets what a desktop with GTK 3 has: GTK,
//   the graphics driver of Mesa, a font and Xvfb. It gets no WebKit: the
//   AppImage must bring that itself. An AppImage never holds the graphics
//   libraries and some base libraries, because they must come from the system.
//   Two of them are not in a small install of Debian or Ubuntu: libgles2 and
//   libgpg-error0. The default install of each desktop of Debian 12 and 13 and
//   of Ubuntu 22.04 and 24.04 has both (GNOME, KDE and Xfce, checked in the
//   package lists on 28 December 2026).
//
// The images have no digest: the test must run on the current state of each
// distribution. A pull of an image or the install of its packages that fails
// two times is not a fault of the app. The test still fails, and the result
// line says "NOT TESTED" with the reason.

import { spawn } from "node:child_process";
import { createWriteStream, mkdirSync, realpathSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const PULL_LIMIT_MS = 300_000;
const RUN_LIMIT_MS = 900_000;
const AT_THE_SAME_TIME = 3;
// The status of the container script when the packages cannot be installed.
const NO_PACKAGES = 90;

const APT = "export DEBIAN_FRONTEND=noninteractive; apt-get update -qq && apt-get install -y -qq";
const DESKTOP = "libegl1 libgles2 libgl1-mesa-dri libgpg-error0 xvfb";
const GTK_T64 = `${APT} libgtk-3-0t64 ${DESKTOP}`;
const DISTRIBUTIONS = {
  "deb-ubuntu-22.04": { image: "docker.io/library/ubuntu:22.04", packages: `${APT} xvfb` },
  "deb-ubuntu-24.04": { image: "docker.io/library/ubuntu:24.04", packages: `${APT} xvfb` },
  "deb-ubuntu-26.04": { image: "docker.io/library/ubuntu:26.04", packages: `${APT} xvfb` },
  "deb-debian-12": { image: "docker.io/library/debian:12", packages: `${APT} xvfb` },
  "deb-debian-13": { image: "docker.io/library/debian:13", packages: `${APT} xvfb` },
  "appimage-ubuntu-22.04": {
    image: "docker.io/library/ubuntu:22.04",
    packages: `${APT} libgtk-3-0 ${DESKTOP}`,
  },
  "appimage-ubuntu-24.04": { image: "docker.io/library/ubuntu:24.04", packages: GTK_T64 },
  "appimage-ubuntu-26.04": { image: "docker.io/library/ubuntu:26.04", packages: GTK_T64 },
  "appimage-debian-12": {
    image: "docker.io/library/debian:12",
    packages: `${APT} libgtk-3-0 ${DESKTOP}`,
  },
  "appimage-debian-13": { image: "docker.io/library/debian:13", packages: GTK_T64 },
  "appimage-fedora": {
    image: "registry.fedoraproject.org/fedora:latest",
    packages: "dnf install -y -q gtk3 mesa-dri-drivers mesa-libEGL xorg-x11-server-Xvfb",
  },
  "appimage-arch": {
    image: "docker.io/library/archlinux:latest",
    packages: "pacman -Syu --noconfirm --needed gtk3 mesa xorg-server-xvfb",
  },
  "appimage-opensuse-tumbleweed": {
    image: "registry.opensuse.org/opensuse/tumbleweed:latest",
    packages:
      "zypper -q -n install libgtk-3-0 Mesa-dri Mesa-libEGL1 xorg-x11-server-Xvfb gawk dejavu-fonts",
  },
};

const root = fileURLToPath(new URL("..", import.meta.url));

function usage(message) {
  console.error(`release-smoke-linux-containers: ${message}`);
  console.error(
    "usage: node scripts/release-smoke-linux-containers.mjs --version <version> --out <folder> --deb <file> --appimage <file> [<name> ...]",
  );
  process.exit(2);
}

function parseArgs(argv) {
  const options = { names: [] };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (["--version", "--out", "--deb", "--appimage"].includes(arg)) {
      options[arg.slice(2)] = argv[i + 1];
      i += 1;
    } else if (Object.hasOwn(DISTRIBUTIONS, arg)) {
      options.names.push(arg);
    } else {
      usage(`unknown option or distribution ${arg}`);
    }
  }
  if (!options.version || !options.out || !options.deb || !options.appimage) {
    usage("give --version, --out, --deb and --appimage");
  }
  return options;
}

// Runs a command with its output in `log`, and returns its status, or the
// reason why it has none.
function run(command, args, log, limitMs) {
  return new Promise((done) => {
    const child = spawn(command, args, { stdio: ["ignore", "pipe", "pipe"], timeout: limitMs });
    child.stdout.pipe(log, { end: false });
    child.stderr.pipe(log, { end: false });
    child.on("error", (error) => done(error.message));
    child.on("close", (code, signal) => done(code ?? `stopped by ${signal}`));
  });
}

async function test(name, options) {
  const { image, packages } = DISTRIBUTIONS[name];
  const file = name.startsWith("deb-") ? options.deb : options.appimage;
  const out = join(options.out, name);
  mkdirSync(out, { recursive: true });
  const log = createWriteStream(join(out, "container.log"));
  const started = Date.now();
  let result;
  let pulled = await run("docker", ["pull", image], log, PULL_LIMIT_MS);
  if (pulled !== 0) {
    pulled = await run("docker", ["pull", image], log, PULL_LIMIT_MS);
  }
  if (pulled !== 0) {
    result = `NOT TESTED: the image ${image} is not available (${pulled}). This is not a fault of the app`;
  } else {
    const container = `aichatrooms-smoke-${name}-${process.pid}`;
    const script = [
      `(${packages}) || (sleep 15; ${packages}) || exit ${NO_PACKAGES}`,
      `exec /node/bin/node /repo/scripts/release-smoke-linux.mjs --version "$1" --out /out "$2"`,
    ].join("\n");
    const status = await run(
      "docker",
      [
        "run",
        "--rm",
        // A first process that ends zombies, as on a real system.
        "--init",
        "--name",
        container,
        "--env",
        "CI=true",
        // The shared memory of a desktop. The webview needs more than 64 MB.
        "--shm-size",
        "1g",
        "--volume",
        `${root}:/repo:ro`,
        "--volume",
        `${resolve(process.execPath, "..", "..")}:/node:ro`,
        "--volume",
        `${file}:/in/${basename(file)}:ro`,
        "--volume",
        `${out}:/out`,
        image,
        "sh",
        "-c",
        script,
        "sh",
        options.version,
        `/in/${basename(file)}`,
      ],
      log,
      RUN_LIMIT_MS,
    );
    if (status === 0) {
      result = "PASS";
    } else if (status === NO_PACKAGES) {
      result = `NOT TESTED: the packages of ${image} cannot be installed. This is not a fault of the app`;
    } else {
      result = `FAIL: ${status}`;
      // The container runs on when only the docker client was stopped.
      await run("docker", ["rm", "--force", container], log, 60_000);
    }
  }
  await new Promise((done) => log.end(done));
  console.log(`${name}: ${result} (${Math.round((Date.now() - started) / 1000)} s)`);
  return { name, result };
}

const options = parseArgs(process.argv.slice(2));
options.out = resolve(options.out);
options.deb = realpathSync(options.deb);
options.appimage = realpathSync(options.appimage);
const names = options.names.length > 0 ? options.names : Object.keys(DISTRIBUTIONS);
const waiting = [...names];
const results = [];
await Promise.all(
  Array.from({ length: AT_THE_SAME_TIME }, async () => {
    for (let name = waiting.shift(); name !== undefined; name = waiting.shift()) {
      results.push(await test(name, options));
    }
  }),
);
const failed = results.filter(({ result }) => result !== "PASS");
for (const { name, result } of failed) {
  console.log(`::error::${name}: ${result}. See ${name}/container.log in the smoke test artifact`);
}
console.log(`${results.length - failed.length} of ${results.length} distributions passed`);
process.exit(failed.length === 0 ? 0 : 1);
