// The source archive of the AppImage (#619).
//
// The AppImage holds GPL and LGPL libraries of Ubuntu 22.04 (the classes
// SOURCE_CLASSES of scripts/notices/system.json) and the AppImage runtime,
// which links libfuse (LGPL 2.1) statically (scripts/appimage-notices.mjs,
// #607). The owner decided on 30 December 2026 to keep the AppImage and meet
// the terms of each licence. For LGPL 2.1 only code (libseccomp2, libfuse), a
// strict reading wants the source at the same place as the binary. So the
// release holds one more file next to the AppImage: a tar archive with the
// exact source packages of these libraries, and the source of the LGPL part
// of the runtime. The notices of the AppImage name the file, and the folder
// of each package in it. The file is not a part of the update: latest.json
// does not name it.
//
// scripts/release-linux.mjs calls `writeSourceArchive` after it packed the
// AppImage, with the entries of the notices: each package, its version, its
// source package and the exact version of the source package (`dpkg-query`
// of the build machine). For each source package:
//
// 1. Launchpad (the system that builds and publishes the Ubuntu archive)
//    gives the publications of that exact version in the primary archive of
//    the series of the build machine (`getPublishedSources`). Only a
//    publication in the pocket Release, Security or Updates, with the state
//    Published or Superseded, counts. A version that is only in -proposed,
//    in a PPA or nowhere fails the run.
// 2. Launchpad gives the files of that publication with the size and the
//    SHA-256 of each one (`sourceFileUrls`). The list must hold exactly one
//    .dsc file with the name of the package and the version.
// 3. The script downloads each file from launchpad.net (which sends it on
//    to launchpadlibrarian.net), and checks the size and the SHA-256.
// 4. The .dsc file must name the source package and the version, and list
//    each other file with the same size and SHA-256 (Checksums-Sha256), and
//    no other file.
//
// Why Launchpad and not `apt-get source` from the signed index of the
// archive: the index of a pocket holds only the last version of each
// package. A runner image holds packages that were current when GitHub made
// it, and the job does not upgrade them. In the run of 30 December 2026,
// 2 of the 17 source packages had a newer version in the archive: gcc-12
// 12.3.0-1ubuntu1~22.04.4 (left the index on 14 December, and the files the
// pool on 16 December) and gstreamer1.0 1.20.3-0ubuntu1.2. `apt-get source`
// cannot get these versions. Launchpad keeps each published version. The
// check trusts Launchpad over HTTPS, not the signing key of the archive.
//
// The runtime source is not an Ubuntu package: system.json pins each file
// by its URL, its size and its SHA-256 (`sourceArchive` of the runtime
// tool). The version is the one that the runtime release uses
// (`versionsFrom`).
//
// The script first gets the file list of each source package (no file
// download), and adds the sizes of all files. When the sum is more than
// LIMITS.totalBytes, it downloads no file. Each download stops at its listed
// size. Each try of a request has a time limit (for all its redirects
// together), and a request has at most LIMITS.tries tries. The whole step
// has the time limit LIMITS.stepMs: after it, each request that is left
// fails at once, so the list of failures always prints before the time
// limit of the job. A request goes only to a host of LAUNCHPAD_HOSTS
// (Ubuntu) or RUNTIME_HOSTS (the pinned runtime files), also after a
// redirect. The run collects each failure, with the name of the package,
// and then fails. When Launchpad does not answer, the release build fails:
// wait, and run it again. No switch skips the archive.
//
// The archive: `<top>/README.txt`, `<top>/SHA256SUMS`,
// `<top>/ubuntu/<source>_<version>/<files of the .dsc>` and
// `<top>/runtime/<pinned files>`, where `<top>` is the file name with no
// `.tar`. The script writes the tar file itself (ustar, sorted, with fixed
// owners and times). The smoke test unpacks it and checks it against the
// notices in the AppImage (`checkSourceArchive`).

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  closeSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  readSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { tmpdir } from "node:os";
import nodePath, { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  copyleftSourcesOfNotices,
  fileVersion,
  RUNTIME_SOURCE_FOLDER,
  SOURCE_CLASSES,
  sourceArchiveTop,
  sourceFolder,
} from "./appimage-notices.mjs";

/** The limits of the downloads. */
export const LIMITS = {
  // One request to the API of Launchpad.
  apiMs: 30_000,
  apiBytes: 4 * 1024 * 1024,
  // One file (the largest, the source of gcc-12, has about 92 MB).
  fileMs: 300_000,
  fileBytes: 1024 * 1024 * 1024,
  // A release file can have at most 2 GiB.
  totalBytes: 1900 * 1024 * 1024,
  // The whole source step (a run of 30 December 2026 took 43 s). The job
  // has 100 minutes, and the build before this step takes 45 to 60.
  stepMs: 20 * 60_000,
  tries: 3,
  waitMs: 5_000,
  redirects: 5,
};

/** The API of Launchpad. */
export const LAUNCHPAD_API = "https://api.launchpad.net/1.0";

/** The hosts of the Ubuntu sources: the API, the file links and the file store of Launchpad. */
export const LAUNCHPAD_HOSTS = ["api.launchpad.net", "launchpad.net", "launchpadlibrarian.net"];

/** The hosts of the pinned runtime files: GitHub and the hosts of its downloads. */
export const RUNTIME_HOSTS = [
  "github.com",
  "codeload.github.com",
  "objects.githubusercontent.com",
  "release-assets.githubusercontent.com",
];

/** The pockets of the archive whose publications count. */
export const POCKETS = ["Release", "Security", "Updates"];

/** The states of a publication that count (Superseded: a newer version came later). */
export const STATUSES = ["Published", "Superseded"];

const root = fileURLToPath(new URL("..", import.meta.url));
const DATA = join(root, "scripts", "notices", "system.json");
const FILE_NAME = /^[A-Za-z0-9][A-Za-z0-9.+~_-]*$/;
const SHA256 = /^[0-9a-f]{64}$/;

/** A failure of the source archive. */
export class SourcesError extends Error {}

function compareText(a, b) {
  return a < b ? -1 : a > b ? 1 : 0;
}

/**
 * The source packages of the entries of the notices (`{ package, class,
 * source, sourceVersion }`) of the classes SOURCE_CLASSES: one item for each
 * source package and version, with its packages, sorted.
 */
export function sourcePackages(entries) {
  const found = new Map();
  for (const entry of entries) {
    if (!SOURCE_CLASSES.includes(entry.class)) continue;
    const key = `${entry.source} ${entry.sourceVersion}`;
    const item = found.get(key) ?? {
      source: entry.source,
      version: entry.sourceVersion,
      packages: [],
    };
    item.packages.push(entry.package);
    found.set(key, item);
  }
  return [...found.values()]
    .map((item) => ({ ...item, packages: item.packages.sort(compareText) }))
    .sort((a, b) => compareText(`${a.source} ${a.version}`, `${b.source} ${b.version}`));
}

/** The name of a source package for the failure texts: its packages and its version. */
export function labelOf(item) {
  return `${item.packages.join(", ")} (source ${item.source} ${item.version})`;
}

/**
 * An error text when a URL is not an https URL of one of `hosts`, with no
 * user, no password and no port; else undefined.
 */
export function urlProblem(url, hosts) {
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return `${url} is not a URL`;
  }
  if (parsed.protocol !== "https:") return `${url} is not an https URL`;
  if (parsed.username !== "" || parsed.password !== "") return `${url} has a user or a password`;
  if (parsed.port !== "") return `${url} has a port`;
  if (!hosts.includes(parsed.hostname))
    return `${url} is not on an allowed host (${hosts.join(", ")})`;
  return undefined;
}

/** The URL of the publications of an exact version of a source package in the primary archive. */
export function publicationsUrl(source, version, series) {
  const query = new URLSearchParams({
    "ws.op": "getPublishedSources",
    source_name: source,
    version,
    exact_match: "true",
    distro_series: `${LAUNCHPAD_API}/ubuntu/${series}`,
  });
  return `${LAUNCHPAD_API}/ubuntu/+archive/primary?${query}`;
}

/**
 * The publication of the exact version from the answer of
 * `getPublishedSources`: one of the primary archive of Ubuntu, of the series,
 * in a pocket of POCKETS, with a state of STATUSES (Published first). Returns
 * `{ publication }` or `{ problem }`.
 */
export function choosePublication(answer, { source, version, series }) {
  const entries = Array.isArray(answer?.entries) ? answer.entries : [];
  const exact = entries.filter(
    (entry) =>
      entry.source_package_name === source &&
      entry.source_package_version === version &&
      entry.archive_link === `${LAUNCHPAD_API}/ubuntu/+archive/primary` &&
      entry.distro_series_link === `${LAUNCHPAD_API}/ubuntu/${series}`,
  );
  const counted = exact
    .filter((entry) => POCKETS.includes(entry.pocket) && STATUSES.includes(entry.status))
    .sort((a, b) => STATUSES.indexOf(a.status) - STATUSES.indexOf(b.status));
  if (counted.length > 0) {
    const publication = counted[0];
    const link = `${LAUNCHPAD_API}/ubuntu/+archive/primary/+sourcepub/`;
    if (
      typeof publication.self_link !== "string" ||
      !publication.self_link.startsWith(link) ||
      !/^\d+$/.test(publication.self_link.slice(link.length))
    ) {
      return { problem: `Launchpad gives the publication link ${publication.self_link}` };
    }
    return { publication };
  }
  const others = exact.map((entry) => `${entry.pocket} ${entry.status}`);
  return {
    problem: `Launchpad has no publication of this version in the Ubuntu archive of ${series} (pockets ${POCKETS.join(", ")}; states ${STATUSES.join(", ")})${others.length > 0 ? `; it has only: ${others.join(", ")}` : ""}. The package does not come from the Ubuntu archive, or the version is wrong`,
  };
}

/** The URL of the files of a publication, with the size and the SHA-256 of each one. */
export function sourceFilesUrl(publication) {
  return `${publication.self_link}?ws.op=sourceFileUrls&include_meta=true`;
}

/**
 * Checks the answer of `sourceFileUrls` (`[{ url, size, sha256 }]`) for a
 * source package and its exact version: each URL is a file link of Launchpad
 * for this package and version, each name is a plain file name of the
 * package, each size and SHA-256 has the right form, no name comes twice, and
 * exactly one file is the .dsc file `<source>_<version with no epoch>.dsc`.
 * Returns `{ files: [{ name, url, size, sha256 }], dsc }` or `{ problems }`.
 */
export function checkSourceFiles(answer, { source, version }) {
  const problems = [];
  if (!Array.isArray(answer) || answer.length === 0) {
    return { problems: ["Launchpad lists no file of this version"] };
  }
  const files = [];
  for (const item of answer) {
    const url = typeof item?.url === "string" ? item.url : "";
    const problem = urlProblem(url, ["launchpad.net"]);
    if (problem !== undefined) {
      problems.push(problem);
      continue;
    }
    const parts = new URL(url).pathname.split("/").map((part) => decodeURIComponent(part));
    const name = parts.at(-1);
    const expected = ["", "ubuntu", "+archive", "primary", "+sourcefiles", source];
    if (
      parts.length !== 8 ||
      expected.some((part, index) => parts[index] !== part) ||
      (parts[6] !== version && parts[6] !== fileVersion(version))
    ) {
      problems.push(`${url} is not a file link of ${source} ${version} on Launchpad`);
      continue;
    }
    if (!FILE_NAME.test(name) || !name.startsWith(`${source}_`)) {
      problems.push(`Launchpad gives the file name ${JSON.stringify(name)}`);
      continue;
    }
    if (!Number.isSafeInteger(item.size) || item.size <= 0 || item.size > LIMITS.fileBytes) {
      problems.push(`Launchpad gives the size ${item.size} for ${name}`);
      continue;
    }
    if (typeof item.sha256 !== "string" || !SHA256.test(item.sha256)) {
      problems.push(`Launchpad gives no SHA-256 for ${name}`);
      continue;
    }
    if (files.some((file) => file.name === name)) {
      problems.push(`Launchpad lists ${name} two times`);
      continue;
    }
    files.push({ name, url, size: item.size, sha256: item.sha256 });
  }
  const dsc = `${source}_${fileVersion(version)}.dsc`;
  const dscs = files.filter((file) => file.name.endsWith(".dsc"));
  if (dscs.length !== 1 || dscs[0].name !== dsc) {
    problems.push(
      `Launchpad lists the .dsc files ${dscs.map((file) => file.name).join(", ") || "(none)"}, not exactly ${dsc}`,
    );
  }
  if (problems.length > 0) return { problems };
  return { files: files.sort((a, b) => compareText(a.name, b.name)), dsc };
}

/**
 * The fields of a .dsc file (signed or not): `{ source, version, files }`,
 * where `files` holds `{ name, size, sha256 }` from Checksums-Sha256.
 */
export function parseDsc(text) {
  let body = text.replace(/\r\n?/g, "\n");
  if (body.startsWith("-----BEGIN PGP SIGNED MESSAGE-----\n")) {
    const start = body.indexOf("\n\n");
    const end = body.indexOf("\n-----BEGIN PGP SIGNATURE-----");
    body = body
      .slice(start + 2, end < 0 ? undefined : end)
      .split("\n")
      .map((line) => line.replace(/^- /, ""))
      .join("\n");
  }
  const fields = {};
  let current;
  for (const line of body.split("\n")) {
    const start = /^([A-Za-z][A-Za-z0-9-]*):[ \t]*(.*)$/.exec(line);
    if (start !== null) {
      current = start[1].toLowerCase();
      fields[current] = [start[2].trim()];
    } else if (current !== undefined && /^[ \t]/.test(line)) {
      fields[current].push(line.trim());
    } else if (line.trim() === "") {
      current = undefined;
    }
  }
  const files = [];
  for (const line of (fields["checksums-sha256"] ?? []).slice(1)) {
    const match = /^([0-9a-f]{64})\s+(\d+)\s+(\S+)$/.exec(line);
    if (match !== null) files.push({ sha256: match[1], size: Number(match[2]), name: match[3] });
  }
  return { source: fields.source?.[0], version: fields.version?.[0], files };
}

/**
 * Checks a .dsc file (`parseDsc`) against its source package, its version,
 * and the files that Launchpad lists (`checkSourceFiles`): the same package
 * and version, and the same other files with the same sizes and SHA-256.
 * Returns the problems.
 */
export function checkDsc(dsc, { source, version }, files, dscName) {
  const problems = [];
  if (dsc.source !== source) problems.push(`the .dsc file names the source ${dsc.source}`);
  if (dsc.version !== version) problems.push(`the .dsc file names the version ${dsc.version}`);
  if (dsc.files.length === 0) problems.push("the .dsc file lists no file (Checksums-Sha256)");
  const others = files.filter((file) => file.name !== dscName);
  for (const listed of dsc.files) {
    const file = others.find((each) => each.name === listed.name);
    if (file === undefined) {
      problems.push(`the .dsc file lists ${listed.name}, which Launchpad does not give`);
    } else if (file.sha256 !== listed.sha256 || file.size !== listed.size) {
      problems.push(`${listed.name} has another size or SHA-256 than the .dsc file lists`);
    }
  }
  for (const file of others) {
    if (!dsc.files.some((listed) => listed.name === file.name)) {
      problems.push(`Launchpad gives ${file.name}, which the .dsc file does not list`);
    }
  }
  return problems;
}

/** The SHA-256 and the size of a file. */
export function hashFile(path) {
  const hash = createHash("sha256");
  const buffer = Buffer.alloc(1024 * 1024);
  const fd = openSync(path, "r");
  let size = 0;
  try {
    for (;;) {
      const count = readSync(fd, buffer, 0, buffer.length, null);
      if (count === 0) break;
      hash.update(buffer.subarray(0, count));
      size += count;
    }
  } finally {
    closeSync(fd);
  }
  return { sha256: hash.digest("hex"), size };
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

// An HTTP status that a new try can fix.
function transient(status) {
  return status === 408 || status === 429 || status >= 500;
}

/** The error when the time limit of the whole source step is over. */
function stepOver() {
  return new SourcesError(
    `the source step used its time limit of ${LIMITS.stepMs / 60_000} minutes (LIMITS.stepMs); Launchpad or GitHub does not answer in time: wait, and run the release again`,
  );
}

/**
 * A request with the rules of this script: each URL (also each redirect) on
 * one of `hosts`, at most LIMITS.redirects redirects, `limitMs` for each try
 * (the redirects and the body included), and at most LIMITS.tries tries for
 * a network error, a time out or a transient status. No try runs after
 * `deadline` (a time of Date.now()), and a try stops at it.
 * `consume(response)` reads the body in the same try. Returns what `consume`
 * returns. Throws a SourcesError.
 */
export async function request(
  url,
  { hosts, limitMs, consume, fetchImpl = fetch, log, deadline = Number.POSITIVE_INFINITY },
) {
  let last;
  for (let attempt = 1; attempt <= LIMITS.tries; attempt += 1) {
    let retry = false;
    const left = deadline - Date.now();
    if (left <= 0) throw stepOver();
    // One signal for the whole try: each redirect and the body. When the
    // rest of the step is shorter than `limitMs`, the step limit ends the try.
    const byStep = left < limitMs;
    const signal = AbortSignal.timeout(byStep ? left : limitMs);
    try {
      let current = url;
      for (let hop = 0; ; hop += 1) {
        const problem = urlProblem(current, hosts);
        if (problem !== undefined) throw new SourcesError(problem);
        const response = await fetchImpl(current, {
          redirect: "manual",
          signal,
          headers: { "user-agent": "aichatrooms-release-build" },
        });
        if (response.status >= 300 && response.status < 400) {
          await response.body?.cancel();
          const location = response.headers.get("location");
          if (location === null || hop >= LIMITS.redirects) {
            throw new SourcesError(`${current} gives a redirect with no target or too many`);
          }
          current = new URL(location, current).toString();
          continue;
        }
        if (!response.ok) {
          await response.body?.cancel();
          retry = transient(response.status);
          throw new SourcesError(`${current.split("?")[0]} gives HTTP ${response.status}`);
        }
        return await consume(response);
      }
    } catch (error) {
      if (byStep && signal.aborted) throw stepOver();
      last = error;
      // A network error or a time out: a new try can fix it.
      if (!(error instanceof SourcesError)) retry = true;
      else if (error.retry === true) retry = true;
      if (!retry || attempt === LIMITS.tries) break;
      if (Date.now() + LIMITS.waitMs * attempt >= deadline) throw stepOver();
      log?.(`try ${attempt} of ${url.split("?")[0]} failed: ${error.message}; next try`);
      await sleep(LIMITS.waitMs * attempt);
    }
  }
  throw last instanceof SourcesError
    ? last
    : new SourcesError(`${url.split("?")[0]}: ${last?.message ?? last}`);
}

/**
 * The JSON of an answer of Launchpad. It reads the body as it comes, and
 * stops at LIMITS.apiBytes bytes.
 */
export async function fetchJson(url, options) {
  return request(url, {
    ...options,
    hosts: LAUNCHPAD_HOSTS,
    limitMs: LIMITS.apiMs,
    consume: async (response) => {
      const chunks = [];
      let size = 0;
      for await (const chunk of response.body ?? []) {
        size += chunk.length;
        if (size > LIMITS.apiBytes) {
          throw new SourcesError(`${url.split("?")[0]} gives more than ${LIMITS.apiBytes} bytes`);
        }
        chunks.push(chunk);
      }
      const text = Buffer.concat(chunks).toString("utf8");
      try {
        return JSON.parse(text);
      } catch {
        throw new SourcesError(`${url.split("?")[0]} gives no JSON`);
      }
    },
  });
}

/**
 * Downloads a file to `path` and checks its size and SHA-256 against
 * `expected` (`{ size, sha256 }`; `size` can be undefined). A file with
 * another size or SHA-256 counts as a failed try. The file gets its name
 * only after the check; a failure leaves no file and no `.part` file.
 * Throws a SourcesError.
 */
export async function downloadFile(url, path, expected, { hosts, fetchImpl, log, deadline }) {
  const partial = `${path}.part`;
  try {
    await download(url, partial, path, expected, { hosts, fetchImpl, log, deadline });
  } finally {
    rmSync(partial, { force: true });
  }
}

async function download(url, partial, path, expected, { hosts, fetchImpl, log, deadline }) {
  await request(url, {
    hosts,
    fetchImpl,
    log,
    deadline,
    limitMs: LIMITS.fileMs,
    consume: async (response) => {
      const hash = createHash("sha256");
      const limit = expected.size ?? LIMITS.fileBytes;
      let size = 0;
      const fd = openSync(partial, "w");
      try {
        for await (const chunk of response.body) {
          size += chunk.length;
          if (size > limit) {
            const error = new SourcesError(`${url} gives more than ${limit} bytes`);
            error.retry = true;
            throw error;
          }
          hash.update(chunk);
          writeSync(fd, chunk);
        }
      } finally {
        closeSync(fd);
      }
      const sha256 = hash.digest("hex");
      if ((expected.size !== undefined && size !== expected.size) || sha256 !== expected.sha256) {
        const error = new SourcesError(
          `${url} gives ${size} bytes with the SHA-256 ${sha256}, not ${expected.size ?? "any"} bytes with ${expected.sha256}`,
        );
        error.retry = true;
        throw error;
      }
      renameSync(partial, path);
    },
  });
}

/**
 * The publication and the checked list of files (`checkSourceFiles`) of one
 * item of `sourcePackages`, from the API of Launchpad. No file download.
 * Throws a SourcesError.
 */
export async function ubuntuSourceFiles(item, { series, fetchImpl, log, deadline }) {
  const answer = await fetchJson(publicationsUrl(item.source, item.version, series), {
    fetchImpl,
    log,
    deadline,
  });
  const chosen = choosePublication(answer, { ...item, series });
  if (chosen.problem !== undefined) throw new SourcesError(chosen.problem);
  const listed = checkSourceFiles(
    await fetchJson(sourceFilesUrl(chosen.publication), { fetchImpl, log, deadline }),
    item,
  );
  if (listed.problems !== undefined) throw new SourcesError(listed.problems.join("; "));
  return { publication: chosen.publication, listed };
}

/**
 * Downloads and checks the files of one item of `sourcePackages`, with the
 * list that `ubuntuSourceFiles` gave, into `<folder>/ubuntu/<source>_<version>`.
 * Then the .dsc file must agree with the list (`checkDsc`). Throws a
 * SourcesError with each problem.
 */
export async function getUbuntuSource(item, listed, { folder, fetchImpl, log, deadline }) {
  const target = join(folder, sourceFolder(item.source, item.version));
  mkdirSync(target, { recursive: true });
  for (const file of listed.files) {
    await downloadFile(file.url, join(target, file.name), file, {
      hosts: LAUNCHPAD_HOSTS,
      fetchImpl,
      log,
      deadline,
    });
  }
  const problems = checkDsc(
    parseDsc(readFileSync(join(target, listed.dsc), "utf8")),
    item,
    listed.files,
    listed.dsc,
  );
  if (problems.length > 0) throw new SourcesError(problems.join("; "));
}

/** The sum of the sizes of a file list. */
function bytesOf(files) {
  return files.reduce((sum, file) => sum + file.size, 0);
}

/**
 * The pinned runtime files (`sourceArchive` of the runtime tool of
 * system.json): each one with a plain name, a URL on RUNTIME_HOSTS, a size
 * and a SHA-256.
 */
export function runtimeSourceFiles(data) {
  const tools = (data.tools ?? []).filter((tool) => tool.sourceArchive !== undefined);
  if (tools.length !== 1) {
    throw new SourcesError(
      `system.json has ${tools.length} tools with a sourceArchive, not one (the runtime)`,
    );
  }
  const files = tools[0].sourceArchive;
  const problems = [];
  for (const file of files) {
    if (!FILE_NAME.test(file.file ?? "")) problems.push(`the runtime file name ${file.file}`);
    if (!SHA256.test(file.sha256 ?? "")) problems.push(`no SHA-256 for ${file.file}`);
    if (!Number.isSafeInteger(file.size) || file.size <= 0 || file.size > LIMITS.fileBytes) {
      problems.push(`no size (1 to ${LIMITS.fileBytes} bytes) for ${file.file}`);
    }
    const problem = urlProblem(file.url, RUNTIME_HOSTS);
    if (problem !== undefined) problems.push(problem);
  }
  if (files.length === 0) problems.push("no runtime file");
  if (problems.length > 0)
    throw new SourcesError(`the runtime sources of system.json: ${problems.join("; ")}`);
  return files;
}

/** The text of README.txt in the archive. */
export function readmeText({ product, version, series, items, runtime }) {
  const lines = [
    `Source archive of the AppImage of ${product} ${version}`,
    "",
    "This archive holds the source of the GPL and LGPL code in",
    `${product.replaceAll(" ", "-")}_${version}_x86_64.AppImage of the same release:`,
    "",
    `- ubuntu/: the source package of the exact version of each Ubuntu ${series} package`,
    `  of the classes ${SOURCE_CLASSES.join(" and ")} in the AppImage (see the section "System`,
    '  packages in the AppImage" of THIRD-PARTY-NOTICES.txt in the AppImage). Each folder',
    '  holds the .dsc file and the files that it names. "dpkg-source -x <file>.dsc"',
    "  unpacks one with the patches of Ubuntu.",
    `- ${RUNTIME_SOURCE_FOLDER}/: the source of the LGPL part of the AppImage runtime, and the`,
    "  source of the runtime with its patch of libfuse and its build scripts.",
    "",
    "SHA256SUMS holds the SHA-256 of each file of this archive.",
    "",
    "Ubuntu source packages:",
  ];
  for (const item of items) {
    lines.push(
      "",
      `${item.source} ${item.version}`,
      `  Folder: ${sourceFolder(item.source, item.version)}`,
      `  For: ${item.packages.join(", ")}`,
      `  Launchpad: https://launchpad.net/ubuntu/+source/${item.source}/${item.version}`,
    );
  }
  lines.push("", "Runtime sources:");
  for (const file of runtime) {
    lines.push(
      "",
      `${RUNTIME_SOURCE_FOLDER}/${file.file}`,
      `  ${file.part}`,
      `  From: ${file.url}`,
    );
  }
  return `${lines.join("\n")}\n`;
}

/** Each file of a folder, with its path in the folder (with `/`), sorted. */
export function filesOf(folder) {
  const files = [];
  const walk = (relative) => {
    for (const entry of readdirSync(join(folder, relative), { withFileTypes: true })) {
      const path = relative === "" ? entry.name : `${relative}/${entry.name}`;
      if (entry.isDirectory()) walk(path);
      else if (entry.isFile()) files.push(path);
      else throw new SourcesError(`${path} is not a file or a folder`);
    }
  };
  walk("");
  return files.sort(compareText);
}

/** The text of SHA256SUMS for the files of a folder (paths in the folder). */
export function sumsText(folder, files) {
  return files.map((path) => `${hashFile(join(folder, path)).sha256}  ${path}\n`).join("");
}

function octal(value, length) {
  return `${value.toString(8).padStart(length - 1, "0")}\0`;
}

/** The ustar header of a file (`path` with `/`, at most 255 bytes). */
export function tarHeader(path, size, mtime = 0) {
  let name = path;
  let prefix = "";
  if (Buffer.byteLength(path) > 100) {
    const cut = path.lastIndexOf("/", 155);
    if (cut < 0 || Buffer.byteLength(path.slice(cut + 1)) > 100) {
      throw new SourcesError(`the path ${path} is too long for the archive`);
    }
    prefix = path.slice(0, cut);
    name = path.slice(cut + 1);
  }
  const header = Buffer.alloc(512);
  const put = (text, offset, length) => {
    const bytes = Buffer.from(text);
    if (bytes.length > length) throw new SourcesError(`the field ${text} is too long`);
    bytes.copy(header, offset);
  };
  put(name, 0, 100);
  put(octal(0o644, 8), 100, 8);
  put(octal(0, 8), 108, 8);
  put(octal(0, 8), 116, 8);
  put(octal(size, 12), 124, 12);
  put(octal(mtime, 12), 136, 12);
  put("        ", 148, 8);
  put("0", 156, 1);
  put("ustar\0", 257, 6);
  put("00", 263, 2);
  put("root", 265, 32);
  put("root", 297, 32);
  put(prefix, 345, 155);
  let sum = 0;
  for (const byte of header) sum += byte;
  put(`${sum.toString(8).padStart(6, "0")}\0 `, 148, 8);
  return header;
}

/**
 * Writes a tar file (ustar) of the files of `folder` (paths in the folder),
 * each below the folder `top`, in the order of `files`, with the owner root,
 * the mode 644 and the time `mtime`.
 */
export function writeTar(folder, files, top, out, mtime = 0) {
  const fd = openSync(out, "w");
  const buffer = Buffer.alloc(1024 * 1024);
  try {
    for (const path of files) {
      const source = join(folder, path);
      const size = statSync(source).size;
      writeSync(fd, tarHeader(`${top}/${path}`, size, mtime));
      const input = openSync(source, "r");
      let written = 0;
      try {
        for (;;) {
          const count = readSync(input, buffer, 0, buffer.length, null);
          if (count === 0) break;
          writeSync(fd, buffer, 0, count);
          written += count;
        }
      } finally {
        closeSync(input);
      }
      if (written !== size) throw new SourcesError(`${path} changed while the archive was written`);
      const pad = (512 - (size % 512)) % 512;
      if (pad > 0) writeSync(fd, Buffer.alloc(pad));
    }
    writeSync(fd, Buffer.alloc(1024));
  } finally {
    closeSync(fd);
  }
}

/** The series of the build machine (VERSION_CODENAME of /etc/os-release). */
function seriesOfMachine() {
  const text = existsSync("/etc/os-release") ? readFileSync("/etc/os-release", "utf8") : "";
  const series = /^VERSION_CODENAME="?([a-z]+)"?$/m.exec(text)?.[1];
  if (series === undefined) throw new SourcesError("/etc/os-release names no VERSION_CODENAME");
  return series;
}

/**
 * The file name of the archive `out` and its top folder. `paths` is
 * node:path (the tests also give path.win32 and path.posix).
 */
export function archiveNames(out, paths = nodePath) {
  const name = paths.basename(out);
  return { name, top: sourceArchiveTop(name) };
}

/**
 * Makes the source archive `out` for the entries of the notices of the
 * AppImage (`writeAppImageNotices`). `log` prints a line. First it gets the
 * file list of each source package; when the sum of the sizes is more than
 * LIMITS.totalBytes, it downloads nothing. It collects each failure, then
 * throws a SourcesError with all of them. The whole step stops at
 * LIMITS.stepMs.
 */
export async function writeSourceArchive({
  entries,
  product,
  version,
  out,
  log,
  series = seriesOfMachine(),
  fetchImpl = fetch,
  data = JSON.parse(readFileSync(DATA, "utf8")),
}) {
  const deadline = Date.now() + LIMITS.stepMs;
  const items = sourcePackages(entries);
  if (items.length === 0) {
    throw new SourcesError(
      `the AppImage has no package of the classes ${SOURCE_CLASSES.join(" and ")}: the notices need a new look`,
    );
  }
  const runtime = runtimeSourceFiles(data);
  const { name, top } = archiveNames(out);
  const work = mkdtempSync(join(tmpdir(), "aichatrooms-sources-"));
  const fail = (failures) =>
    new SourcesError(
      `the source archive of the AppImage fails (${failures.length}):\n${failures.map((each) => `  - ${each}`).join("\n")}`,
    );
  try {
    const failures = [];
    log(
      `sources: ${items.length} source packages for the ${entries.filter((entry) => SOURCE_CLASSES.includes(entry.class)).length} packages of the classes ${SOURCE_CLASSES.join(" and ")}, from Launchpad (${LAUNCHPAD_HOSTS.join(", ")}), series ${series}`,
    );
    // 1. The file list of each source package, with no download.
    const lists = [];
    for (const item of items) {
      try {
        lists.push({
          item,
          ...(await ubuntuSourceFiles(item, { series, fetchImpl, log, deadline })),
        });
      } catch (error) {
        if (!(error instanceof SourcesError)) throw error;
        failures.push(`${labelOf(item)}: ${error.message}`);
        log(`sources: FAILED ${labelOf(item)}: ${error.message}`);
      }
    }
    // 2. The sum of the sizes, before the first download.
    const total =
      lists.reduce((sum, each) => sum + bytesOf(each.listed.files), 0) + bytesOf(runtime);
    if (total > LIMITS.totalBytes) {
      failures.push(
        `the sources have ${total} bytes, more than the limit of ${LIMITS.totalBytes} bytes for a release file; no file was downloaded`,
      );
      throw fail(failures);
    }
    // 3. The downloads. Each one stops at its listed or pinned size.
    for (const { item, publication, listed } of lists) {
      try {
        await getUbuntuSource(item, listed, { folder: work, fetchImpl, log, deadline });
        log(
          `sources: ${item.source} ${item.version} (Launchpad: ${publication.pocket}, ${publication.status}) for ${item.packages.join(", ")}: ${listed.files.length} files, ${bytesOf(listed.files)} bytes, size and SHA-256 checked, the .dsc file agrees`,
        );
      } catch (error) {
        if (!(error instanceof SourcesError)) throw error;
        failures.push(`${labelOf(item)}: ${error.message}`);
        log(`sources: FAILED ${labelOf(item)}: ${error.message}`);
      }
    }
    mkdirSync(join(work, RUNTIME_SOURCE_FOLDER), { recursive: true });
    for (const file of runtime) {
      try {
        await downloadFile(
          file.url,
          join(work, RUNTIME_SOURCE_FOLDER, file.file),
          { size: file.size, sha256: file.sha256 },
          { hosts: RUNTIME_HOSTS, fetchImpl, log, deadline },
        );
        log(
          `sources: runtime ${file.file}: ${file.size} bytes, SHA-256 ${file.sha256} (pinned in system.json)`,
        );
      } catch (error) {
        if (!(error instanceof SourcesError)) throw error;
        failures.push(`the runtime source ${file.file}: ${error.message}`);
        log(`sources: FAILED the runtime source ${file.file}: ${error.message}`);
      }
    }
    if (failures.length > 0) throw fail(failures);
    writeFileSync(
      join(work, "README.txt"),
      readmeText({ product, version, series, items, runtime }),
    );
    const files = filesOf(work).filter((path) => path !== "SHA256SUMS");
    writeFileSync(join(work, "SHA256SUMS"), sumsText(work, files));
    mkdirSync(dirname(out), { recursive: true });
    writeTar(work, [...files, "SHA256SUMS"].sort(compareText), top, out);
    log(
      `sources: wrote ${name}: ${items.length} source packages and ${runtime.length} runtime files, ${total} bytes of sources, ${statSync(out).size} bytes in all`,
    );
    return { items, runtime, bytes: total };
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

/**
 * Checks an unpacked source archive (`folder` holds its top folder) against
 * the notices file of the AppImage (`noticesText`) and the pinned runtime
 * files: the archive has the name that the notices give, one top folder, a
 * folder with a valid .dsc file for each package of SOURCE_CLASSES in the
 * notices (with each file that the .dsc names, at its size and SHA-256), no
 * other source package, each pinned runtime file with its SHA-256, and a
 * SHA256SUMS that holds each file. Returns an error text, or undefined.
 */
export function checkSourceArchive({ noticesText, folder, archiveName, data }) {
  const notices = copyleftSourcesOfNotices(noticesText);
  if (notices.packages.length === 0) {
    return `the notices of the AppImage name no package of the classes ${SOURCE_CLASSES.join(" and ")}`;
  }
  const top = sourceArchiveTop(archiveName);
  const named = new Set([
    ...notices.packages.map((entry) => entry.archive),
    notices.runtime?.archive,
  ]);
  if (named.size !== 1 || !named.has(archiveName)) {
    return `the notices of the AppImage name the source archive ${[...named].join(", ")}, not ${archiveName}`;
  }
  const tops = readdirSync(folder);
  if (tops.length !== 1 || tops[0] !== top) {
    return `the source archive must hold only the folder ${top}, it holds ${tops.join(", ")}`;
  }
  const base = join(folder, top);
  const files = filesOf(base);
  const problems = [];
  const folders = new Set();
  for (const entry of notices.packages) {
    const expected = `${top}/${sourceFolder(entry.source, entry.sourceVersion)}`;
    if (entry.folder !== expected) {
      problems.push(
        `${entry.package}: the notices give the folder ${entry.folder}, not ${expected}`,
      );
      continue;
    }
    const relative = sourceFolder(entry.source, entry.sourceVersion);
    if (folders.has(relative)) continue;
    folders.add(relative);
    const dscName = `${entry.source}_${fileVersion(entry.sourceVersion)}.dsc`;
    const dscPath = join(base, relative, dscName);
    if (!existsSync(dscPath)) {
      problems.push(
        `${entry.package} (source ${entry.source} ${entry.sourceVersion}): the archive has no ${relative}/${dscName}`,
      );
      continue;
    }
    const dsc = parseDsc(readFileSync(dscPath, "utf8"));
    const inFolder = files
      .filter((path) => path.startsWith(`${relative}/`))
      .map((path) => {
        const { sha256, size } = hashFile(join(base, path));
        return { name: path.slice(relative.length + 1), sha256, size };
      });
    const found = checkDsc(
      dsc,
      { source: entry.source, version: entry.sourceVersion },
      inFolder,
      dscName,
    );
    if (found.length > 0) {
      problems.push(
        `${entry.package} (source ${entry.source} ${entry.sourceVersion}): ${found.join("; ")}`,
      );
    }
  }
  const extra = [
    ...new Set(
      files
        .filter((path) => path.startsWith("ubuntu/"))
        .map((path) => path.split("/").slice(0, 2).join("/")),
    ),
  ].filter((each) => !folders.has(each));
  if (extra.length > 0) {
    problems.push(
      `the archive holds source packages that the notices do not name: ${extra.join(", ")}`,
    );
  }
  if (notices.runtime?.folder !== `${top}/${RUNTIME_SOURCE_FOLDER}`) {
    problems.push(`the notices give the runtime folder ${notices.runtime?.folder}`);
  }
  for (const file of runtimeSourceFiles(data)) {
    const path = join(base, RUNTIME_SOURCE_FOLDER, file.file);
    if (!existsSync(path)) {
      problems.push(`the archive has no ${RUNTIME_SOURCE_FOLDER}/${file.file}`);
    } else if (hashFile(path).sha256 !== file.sha256) {
      problems.push(`${RUNTIME_SOURCE_FOLDER}/${file.file} has another SHA-256 than the pin`);
    }
  }
  if (!files.includes("SHA256SUMS") || !files.includes("README.txt")) {
    problems.push("the archive has no SHA256SUMS or no README.txt");
  } else {
    const listed = readFileSync(join(base, "SHA256SUMS"), "utf8");
    const expected = sumsText(
      base,
      files.filter((path) => path !== "SHA256SUMS"),
    );
    if (listed !== expected)
      problems.push("SHA256SUMS of the archive does not agree with its files");
  }
  return problems.length > 0 ? problems.join("\n  - ") : undefined;
}

/**
 * Runs the tar program of the system with `args` in the folder `cwd`, with
 * the archive on its standard input (`-f -`). So no path goes to tar as an
 * argument: GNU tar reads `C:\...` as a remote host, and the tar programs of
 * Windows differ in how they read a path.
 */
export function runTar(archive, args, cwd) {
  const input = openSync(archive, "r");
  try {
    return spawnSync("tar", [...args, "-f", "-"], {
      cwd,
      stdio: [input, "pipe", "pipe"],
      encoding: "utf8",
      timeout: 300_000,
    });
  } finally {
    closeSync(input);
  }
}

/**
 * Unpacks a source archive into `folder` with the tar program of the system.
 * Returns an error text, or undefined.
 */
export function unpackSourceArchive(archive, folder) {
  mkdirSync(folder, { recursive: true });
  const result = runTar(archive, ["-x"], folder);
  if (result.error || result.status !== 0) {
    return `tar cannot unpack ${archive}: ${result.error?.message ?? result.stderr.trim()}`;
  }
  return undefined;
}

/**
 * `node scripts/appimage-sources.mjs --sizes --series <series> <source>=<version>...`:
 * the publication and the size of each source package, from the API of
 * Launchpad only (no file download), and the sum. For a look before a
 * release; the release build does not use it.
 */
async function sizes(args) {
  const series = args[args.indexOf("--series") + 1];
  const pairs = args.filter((arg) => arg.includes("="));
  if (!/^[a-z]+$/.test(series ?? "") || pairs.length === 0) {
    console.error(
      "usage: node scripts/appimage-sources.mjs --sizes --series <series> <source>=<version>...",
    );
    process.exit(2);
  }
  let total = 0;
  let failed = false;
  for (const pair of pairs) {
    const [source, version] = pair.split("=");
    const item = { source, version, packages: [] };
    try {
      const { publication, listed } = await ubuntuSourceFiles(item, {
        series,
        log: (line) => console.error(`appimage-sources: ${line}`),
      });
      const bytes = bytesOf(listed.files);
      total += bytes;
      console.log(
        `${source} ${version}: ${publication.pocket} ${publication.status}, ${listed.files.length} files, ${bytes} bytes`,
      );
    } catch (error) {
      if (!(error instanceof SourcesError)) throw error;
      failed = true;
      console.log(`${source} ${version}: FAIL: ${error.message}`);
    }
  }
  console.log(`total: ${total} bytes`);
  if (failed) process.exitCode = 1;
}

if (process.argv[1] === fileURLToPath(import.meta.url) && process.argv.includes("--sizes")) {
  await sizes(process.argv.slice(2));
}
