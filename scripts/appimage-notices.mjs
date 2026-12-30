// The licence notices of the system libraries in the AppImage (#607).
//
// The AppImage holds shared libraries of the build machine (Ubuntu 22.04):
// linuxdeploy copies each library that the program needs and that is not on
// the exclude list of AppImage, for example WebKitGTK, GTK and GLib. They are
// not crates and not npm packages, so scripts/third-party-notices.mjs does not
// list them. The Debian package, the macOS app and the Windows installer hold
// no such libraries.
//
// scripts/release-linux.mjs calls `writeAppImageNotices` on the AppDir before
// it packs the AppImage again. The function:
//
// 1. Finds each ELF file of the AppDir that is not a file of the app itself
//    (the program in usr/bin and the AppRun program of the bundler).
// 2. Finds the Ubuntu package of each one (`dpkg -S`), and the version and the
//    source package of each package (`dpkg-query`).
// 3. Reads the copyright file of each package (/usr/share/doc/<package>/
//    copyright) and checks it against the reviewed list
//    scripts/notices/system.json (the rules are below).
// 4. Prints the full list: each package, its version, its source, its
//    libraries and the licences of its copyright file.
// 5. Adds a section to THIRD-PARTY-NOTICES.txt of the AppDir: one entry for
//    each package (its libraries, its licence and the URL of the source of the
//    exact version), and the copyright file of each package. The button
//    "Third-party notices" of the app thus shows them. The Debian package
//    keeps the file with no such section: it holds no such library.
//
// The rules of scripts/notices/system.json. Each package needs a reviewed
// entry; a package with no entry fails the run, and the run prints a proposed
// entry for it.
//
// - A copyright file in the machine-readable format of Debian (DEP-5, with a
//   first line "Format: ..."): the script reads the `License:` field of the
//   header and of each `Files:` paragraph. The licences of the entry must be
//   the same set; a new or a removed licence fails the run.
// - A copyright file in free text: the script cannot read its licences. A
//   person reads the file and writes its licences in the entry, with the
//   SHA-256 of the text (`textSha256`). A changed text fails the run.
// - Each licence of the entry must be on `allowedLicences`. A licence of the
//   form "A or B" needs a choice (`choices`, for example dbus: AFL-2.1).
//   `notShipped` names a licence that covers only files that the AppImage does
//   not hold (with the reason); each one needs the word of the owner. The GPL
//   without an exception is never on `allowedLicences` without the word of the
//   owner.
//
// A library with no package, a package with no copyright file, a file over
// the bounds, and a notices file over LIMITS.outputBytes also fail the run.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  closeSync,
  existsSync,
  lstatSync,
  openSync,
  readdirSync,
  readFileSync,
  readSync,
  realpathSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  cleanText,
  FIRST_LINE,
  LIMITS,
  NOTICES_FILE,
  NoticesError,
  pathInText,
  sizeProblem,
} from "./third-party-notices.mjs";

/** The title of the section of the system libraries. */
export const SYSTEM_TITLE = "System libraries in the AppImage";

/** The libraries that the notices of each AppImage must name (the smoke test checks them). */
export const REQUIRED_LIBRARIES = [
  { name: "WebKitGTK", pattern: /^libwebkit2gtk-4\.1\.so/ },
  { name: "GTK", pattern: /^libgtk-3\.so/ },
  { name: "GLib", pattern: /^libglib-2\.0\.so/ },
];

const root = fileURLToPath(new URL("..", import.meta.url));
const DATA = join(root, "scripts", "notices", "system.json");
const WRAP = 80;
// The fields of each package that dpkg-query prints: dpkg-query reads the
// escapes \t and \n of the format itself.
// biome-ignore lint/suspicious/noTemplateCurlyInString: a format of dpkg-query, not a template.
const QUERY_FORMAT = "${Package}\\t${Version}\\t${Source}\\n";

function compareText(a, b) {
  return a < b ? -1 : a > b ? 1 : 0;
}

/** The SHA-256 of a text after `cleanText`, in hex. */
export function textSha256(text) {
  return createHash("sha256").update(cleanText(text)).digest("hex");
}

/** True when the bytes start with the magic number of an ELF file. */
export function isElf(bytes) {
  return (
    bytes.length >= 4 &&
    bytes[0] === 0x7f &&
    bytes[1] === 0x45 &&
    bytes[2] === 0x4c &&
    bytes[3] === 0x46
  );
}

/**
 * The packages of each path of the output of `dpkg -S`: a Map from the path to
 * the names of the packages (with the architecture, as dpkg gives it). A line
 * that is not of the form "<packages>: <path>" (a diversion) does not count.
 */
export function parseDpkgSearch(output) {
  const found = new Map();
  for (const line of output.split("\n")) {
    const match = /^([a-z0-9][a-z0-9+.:-]*(?:, [a-z0-9][a-z0-9+.:-]*)*): (\/.*)$/.exec(line.trim());
    if (match === null) continue;
    found.set(match[2], match[1].split(", "));
  }
  return found;
}

/** The name of a package with no architecture: "libgtk-3-0:amd64" gives "libgtk-3-0". */
export function packageName(name) {
  return name.replace(/:[a-z0-9]+$/, "");
}

/**
 * One line of `dpkg-query -W -f '${Package}\t${Version}\t${Source}\n'`. The
 * field Source is empty (the source has the name of the package), a name, or
 * a name and a version in brackets (the source has another version).
 */
export function parseDpkgQuery(line) {
  const [name, version, source = ""] = line.split("\t");
  const match = /^(\S+)(?: \((\S+)\))?$/.exec(source.trim());
  return {
    package: name,
    version,
    source: match?.[1] ?? name,
    sourceVersion: match?.[2] ?? version,
  };
}

/** The URL of the source package of an exact version on Launchpad. */
export function sourceUrl(source, version) {
  return `https://launchpad.net/ubuntu/+source/${source}/${version}`;
}

/**
 * The licences of a copyright file. A file in the format DEP-5 gives
 * `{ format: "dep5", licences, files }`: `licences` holds the first line of the
 * `License:` field of the header and of each `Files:` paragraph, sorted, and
 * `files` maps each licence to the file patterns of its paragraphs. A file in
 * free text gives `{ format: "free", licences: [], files: {} }`.
 */
export function parseCopyright(text) {
  const clean = text.replace(/\r\n?/g, "\n");
  const first = clean.split("\n").find((line) => line.trim() !== "") ?? "";
  if (!/^Format(-Specification)?:/i.test(first)) return { format: "free", licences: [], files: {} };
  const files = {};
  const paragraphs = clean.split(/\n[ \t]*\n/);
  paragraphs.forEach((paragraph, index) => {
    const fields = {};
    let current;
    for (const line of paragraph.split("\n")) {
      const start = /^([A-Za-z][A-Za-z0-9-]*):[ \t]?(.*)$/.exec(line);
      if (start !== null) {
        current = start[1].toLowerCase();
        fields[current] = [start[2]];
      } else if (current !== undefined && /^[ \t]/.test(line)) {
        fields[current].push(line.trim());
      }
    }
    if (fields.license === undefined) return;
    if (index !== 0 && fields.files === undefined) return;
    const licence = fields.license[0].replace(/\s+/g, " ").trim();
    if (licence === "") return;
    const patterns =
      index === 0 && fields.files === undefined
        ? ["(header)"]
        : fields.files.join(" ").split(/\s+/).filter(Boolean);
    files[licence] = [...(files[licence] ?? []), ...patterns];
  });
  return { format: "dep5", licences: Object.keys(files).sort(compareText), files };
}

/** The alternatives of a licence of Debian: "A or B", "A | B". */
const ALTERNATIVES = /\s(or|\|)\s/i;

/** The parts of a License field of Debian: "A and B", "A, and B or C". */
export function licenceParts(licence) {
  return licence
    .split(/,?\s+and\s+/i)
    .map((part) => part.trim())
    .filter(Boolean);
}

/** True for a licence of the GPL family that is not the LGPL. */
function strongCopyleft(licence) {
  return /(^|[^l])gpl/i.test(licence);
}

/**
 * Checks the packages against the reviewed data (scripts/notices/system.json).
 * Each package: `{ package, version, source, sourceVersion, libraries,
 * copyright }` (`copyright` is undefined when the package has no copyright
 * file). Returns `{ entries, problems, notes, report, proposals }`: the
 * entries for the text, the problems (the run fails when there is one), the
 * notes (warnings), the lines of the full list, and a proposed entry for each
 * package with no entry.
 */
export function checkSystemPackages(packages, data) {
  const allowed = new Set(data.allowedLicences ?? []);
  const problems = [];
  const notes = [];
  const report = [];
  const proposals = [];
  const entries = [];
  for (const pkg of [...packages].sort((a, b) => compareText(a.package, b.package))) {
    const label = `${pkg.package} ${pkg.version}`;
    report.push(`${label} (source ${pkg.source} ${pkg.sourceVersion})`);
    report.push(`  libraries: ${pkg.libraries.join(", ")}`);
    if (pkg.copyright === undefined) {
      problems.push(
        `the package ${label} has no copyright file /usr/share/doc/${pkg.package}/copyright`,
      );
      continue;
    }
    const parsed = parseCopyright(pkg.copyright);
    const hash = textSha256(pkg.copyright);
    if (parsed.format === "dep5") {
      report.push("  copyright file: DEP-5");
      for (const licence of parsed.licences) {
        report.push(`  licence ${licence}: ${parsed.files[licence].join(" ")}`);
      }
    } else {
      report.push(`  copyright file: free text, textSha256 ${hash}`);
    }
    const entry = (data.packages ?? []).find((each) => each.package === pkg.package);
    if (entry === undefined) {
      problems.push(`the package ${label} has no reviewed entry in scripts/notices/system.json`);
      proposals.push(
        JSON.stringify(
          parsed.format === "dep5"
            ? { package: pkg.package, licences: parsed.licences, reason: "" }
            : { package: pkg.package, licences: [], textSha256: hash, reason: "" },
        ),
      );
      continue;
    }
    const licences = [...(entry.licences ?? [])].sort(compareText);
    if (parsed.format === "dep5") {
      const added = parsed.licences.filter((each) => !licences.includes(each));
      const removed = licences.filter((each) => !parsed.licences.includes(each));
      if (added.length > 0 || removed.length > 0) {
        problems.push(
          `the copyright file of ${label} has other licences than its entry: new ${added.join("; ") || "none"}, gone ${removed.join("; ") || "none"}`,
        );
      }
    } else if (entry.textSha256 !== hash) {
      problems.push(
        `the copyright file of ${label} is in free text and changed (textSha256 ${hash}): read it again and update its entry`,
      );
    }
    const shown = [];
    for (const licence of licences) {
      if (entry.notShipped?.[licence] !== undefined) {
        notes.push(
          `${label}: the licence ${licence} covers only files that the AppImage does not hold: ${entry.notShipped[licence]}`,
        );
        continue;
      }
      // A field of Debian can join licences: "A and B", "A, and B or C".
      // Each part must be allowed; a part with alternatives needs a choice.
      const parts = [];
      for (const part of licenceParts(licence)) {
        const chosen = entry.choices?.[part];
        if (chosen === undefined && ALTERNATIVES.test(part)) {
          problems.push(
            `${label} has the licence "${part}": its entry must name the choice (choices)`,
          );
          continue;
        }
        const effective = chosen ?? part;
        if (!allowed.has(effective)) {
          problems.push(
            `${label} has the licence "${effective}", which is not on allowedLicences of scripts/notices/system.json${strongCopyleft(effective) ? "; a GPL licence needs the word of the owner" : ""}`,
          );
        }
        parts.push(chosen === undefined ? part : `${chosen} (the choice of "${part}")`);
      }
      if (parts.length > 0) shown.push(parts.join(" and "));
    }
    entries.push({ ...pkg, licences: shown, text: cleanText(pkg.copyright) });
  }
  return { entries, problems, notes, report, proposals };
}

function wrap(prefix, words, indent) {
  const lines = [];
  let line = prefix;
  for (const word of words) {
    if (line.length + 1 + word.length > WRAP && line.trim() !== prefix.trim()) {
      lines.push(line);
      line = `${indent}${word}`;
    } else {
      line = `${line} ${word}`;
    }
  }
  lines.push(line);
  return lines.join("\n");
}

/** The section of the system libraries: the entries, then the copyright files. */
export function renderSystemSection(entries, system) {
  const ids = new Map();
  const users = [];
  const out = [
    "",
    `== ${SYSTEM_TITLE} ==`,
    "",
    wrap(
      "",
      `The AppImage also holds libraries of the build system (${system}). Each library keeps its licence. Each entry names the package of the system, its libraries, its licence, and where the source of the exact version is. The second part gives the copyright file of each package.`.split(
        " ",
      ),
      "",
    ).trimStart(),
  ];
  for (const entry of entries) {
    if (!ids.has(entry.text)) {
      ids.set(entry.text, ids.size + 1);
      users.push([]);
    }
    const id = ids.get(entry.text);
    users[id - 1].push(`${entry.package} ${entry.version}`);
    out.push(
      "",
      `${entry.package} ${entry.version}`,
      wrap("  Licence:", entry.licences.join("; ").split(" "), "           "),
      wrap(
        "  Libraries:",
        entry.libraries.map((each, index, all) => (index < all.length - 1 ? `${each},` : each)),
        "             ",
      ),
      `  Source: ${entry.source} ${entry.sourceVersion}, ${sourceUrl(entry.source, entry.sourceVersion)}`,
      `  Text: S${id}`,
    );
  }
  out.push("", "== Copyright files of the system libraries ==");
  for (const [text, id] of ids) {
    out.push(
      "",
      `---- System text S${id} ----`,
      wrap(
        "Used by:",
        users[id - 1].map((each, index, all) => (index < all.length - 1 ? `${each},` : each)),
        "  ",
      ),
      "",
      text,
    );
  }
  return `${out.join("\n")}\n`;
}

/**
 * The notices file of the AppImage: the file of the Debian package, with the
 * count of the system packages in its first part and their section at the end.
 */
export function addSystemSection(base, section, count) {
  if (!base.startsWith(FIRST_LINE))
    throw new NoticesError(`the notices file does not start with "${FIRST_LINE}"`);
  if (base.includes(`== ${SYSTEM_TITLE} ==`))
    throw new NoticesError("the notices file has the system section already");
  const end = base.indexOf("\n\n== ");
  if (end < 0) throw new NoticesError("the notices file has no section");
  return `${base.slice(0, end)}\n${SYSTEM_TITLE}: ${count}${base.slice(end)}${section}`;
}

/**
 * Checks the notices file of an AppImage: it has the section of the system
 * libraries, and the section names a library of each of REQUIRED_LIBRARIES.
 * Returns an error text, or undefined when the file passes.
 */
export function checkSystemNotices(text) {
  const start = text.indexOf(`\n== ${SYSTEM_TITLE} ==\n`);
  if (start < 0) return `the notices file of the AppImage has no section "${SYSTEM_TITLE}"`;
  const count = Number(new RegExp(`^${SYSTEM_TITLE}: (\\d+)$`, "m").exec(text)?.[1] ?? 0);
  if (!(count > 0))
    return `the notices file of the AppImage counts no ${SYSTEM_TITLE.toLowerCase()}`;
  const names = [];
  const section = text.slice(start);
  for (const match of section.matchAll(/^ {2}Libraries: ((?:.*\n)(?: {13}.*\n)*)/gm)) {
    for (const path of match[1].split(/[\s,]+/).filter(Boolean)) names.push(basename(path));
  }
  for (const library of REQUIRED_LIBRARIES) {
    if (!names.some((name) => library.pattern.test(name))) {
      return `the notices file of the AppImage names no library of ${library.name}`;
    }
  }
  return undefined;
}

/** An error text when the notices file of the Debian package has the system section, else undefined. */
export function checkNoSystemNotices(text) {
  return text.includes(`== ${SYSTEM_TITLE} ==`) || new RegExp(`^${SYSTEM_TITLE}: `, "m").test(text)
    ? `the notices file of the Debian package has the section "${SYSTEM_TITLE}", but the package holds no system library`
    : undefined;
}

// ---- The build machine ----

/** Each file of a folder with its path in the folder, sorted; no symbolic link. */
function filesOf(folder, limits = LIMITS) {
  const files = [];
  const walk = (relative, depth) => {
    if (depth > limits.depth)
      throw new NoticesError(
        `the folder ${relative} of the AppDir is deeper than ${limits.depth} folders`,
      );
    for (const entry of readdirSync(join(folder, relative), { withFileTypes: true })) {
      const path = relative === "" ? entry.name : `${relative}/${entry.name}`;
      if (entry.isDirectory()) walk(path, depth + 1);
      else if (entry.isFile()) files.push(path);
      if (files.length > limits.entries)
        throw new NoticesError(`the AppDir has more than ${limits.entries} files`);
    }
  };
  walk("", 0);
  return files.sort(compareText);
}

/**
 * The ELF files of the AppDir that the build machine gave: each ELF file but
 * the files of the app (`own`, paths in the AppDir).
 */
export function systemFilesOf(appDir, own) {
  return filesOf(appDir).filter((path) => {
    if (own.includes(path)) return false;
    const bytes = Buffer.alloc(4);
    const handle = openSync(join(appDir, path), "r");
    try {
      readSync(handle, bytes, 0, 4, 0);
    } finally {
      closeSync(handle);
    }
    return isElf(bytes);
  });
}

/**
 * The output of `dpkg -S` with each link replaced by the packages of its
 * target: `links` maps the path of a link to the path of its target, and
 * `targets` is the output of `dpkg -S` for the targets. A link whose target
 * has no package keeps its own packages.
 */
export function followLinks(matches, links, targets) {
  const out = new Map();
  for (const [path, names] of matches) {
    out.set(path, targets.get(links.get(path)) ?? names);
  }
  return out;
}

/**
 * The packages of the files (paths in the AppDir), from the output of
 * `dpkg -S` for each base name. A file must come from exactly one package.
 * Returns `{ packages: Map<package, paths>, problems }`.
 */
export function packagesOfFiles(files, search) {
  const problems = [];
  const packages = new Map();
  for (const file of files) {
    const name = basename(file);
    const owners = new Set();
    for (const [path, names] of search) {
      if (basename(path) === name) for (const each of names) owners.add(each);
    }
    // A package of another architecture (multiarch) does not count.
    const own = [...owners].filter((each) => !/:(i386|armhf|arm64)$/.test(each));
    if (own.length === 0) {
      problems.push(
        `the AppImage file ${file} comes from no package of the build machine (dpkg -S)`,
      );
    } else if (own.length > 1) {
      problems.push(
        `the AppImage file ${file} comes from more than one package: ${own.sort(compareText).join(", ")}`,
      );
    } else {
      packages.set(own[0], [...(packages.get(own[0]) ?? []), file]);
    }
  }
  return { packages, problems };
}

function run(command, args) {
  return spawnSync(command, args, { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
}

function systemName() {
  const text = existsSync("/etc/os-release") ? readFileSync("/etc/os-release", "utf8") : "";
  return /^PRETTY_NAME="?([^"\n]*)"?$/m.exec(text)?.[1] ?? "Linux";
}

/**
 * Adds the notices of the system libraries to the notices file of the AppDir.
 * Linux only, on the build machine of the release. `log` prints a line.
 * Throws a NoticesError with each problem; the full list is printed first.
 */
export function writeAppImageNotices({ appDir, productName, log }) {
  const desktops = readdirSync(appDir).filter((name) => name.endsWith(".desktop"));
  if (desktops.length !== 1)
    throw new NoticesError(`the AppDir has ${desktops.length} desktop files, not one`);
  const exec = /^Exec=(\S+)/m.exec(readFileSync(join(appDir, desktops[0]), "utf8"))?.[1];
  if (exec === undefined) throw new NoticesError("the desktop file of the AppDir names no program");
  // The files of the app itself: its program and the AppRun of the bundler.
  const own = [`usr/bin/${basename(exec)}`, "AppRun"];
  const files = systemFilesOf(appDir, own);
  // The other files (data of the system packages, the icons and the resources
  // of the app) only go to the log, for the review of the list.
  const others = filesOf(appDir).filter((path) => !files.includes(path) && !own.includes(path));
  log(`the AppDir holds ${others.length} files that are not ELF files:`);
  for (const path of others) log(`  ${path}`);
  const search = run("dpkg", ["-S", ...files.map((file) => `*/${basename(file)}`)]);
  if (search.error) throw new NoticesError(`dpkg -S failed: ${search.error.message}`);
  // A name that a -dev package holds as a link (libgio-2.0.so) belongs to
  // the package of the file that the link points to.
  const matches = parseDpkgSearch(search.stdout);
  const links = new Map();
  for (const path of matches.keys()) {
    if (existsSync(path) && lstatSync(path).isSymbolicLink()) links.set(path, realpathSync(path));
  }
  const targets = links.size === 0 ? undefined : run("dpkg", ["-S", ...new Set(links.values())]);
  const found = packagesOfFiles(
    files,
    followLinks(matches, links, parseDpkgSearch(targets?.stdout ?? "")),
  );
  const names = [...found.packages.keys()].sort(compareText);
  const query =
    names.length === 0
      ? { stdout: "", status: 0 }
      : run("dpkg-query", ["-W", "-f", QUERY_FORMAT, ...names]);
  if (query.error || query.status !== 0) {
    throw new NoticesError(`dpkg-query failed: ${query.error?.message ?? query.stderr.trim()}`);
  }
  const rows = query.stdout.split("\n").filter(Boolean).map(parseDpkgQuery);
  const packages = names.map((name) => {
    const row = rows.find((each) => each.package === packageName(name));
    if (row === undefined) throw new NoticesError(`dpkg-query gives no version of ${name}`);
    const copyright = join("/usr/share/doc", packageName(name), "copyright");
    let text;
    if (existsSync(copyright)) {
      if (statSync(copyright).size > LIMITS.textBytes) {
        throw new NoticesError(
          `the copyright file of ${name} has more than ${LIMITS.textBytes} bytes`,
        );
      }
      text = readFileSync(copyright, "utf8");
    }
    return {
      ...row,
      package: packageName(name),
      libraries: found.packages.get(name),
      copyright: text,
    };
  });
  const data = JSON.parse(readFileSync(DATA, "utf8"));
  const result = checkSystemPackages(packages, data);
  log(
    `${files.length} files of the AppImage come from ${packages.length} packages of the build machine:`,
  );
  for (const line of result.report) log(`  ${line}`);
  for (const line of result.notes) log(`NOTE: ${line}`);
  for (const line of result.proposals)
    log(`proposed entry for scripts/notices/system.json (review it first): ${line}`);
  const problems = [...found.problems, ...result.problems];
  if (problems.length > 0) {
    throw new NoticesError(
      `the notices of the system libraries fail:\n${problems.map((each) => `  - ${each}`).join("\n")}`,
    );
  }
  const file = join(appDir, "usr", "lib", productName, NOTICES_FILE);
  if (!existsSync(file))
    throw new NoticesError(`the AppDir has no ${NOTICES_FILE} at usr/lib/${productName}`);
  const text = addSystemSection(
    readFileSync(file, "utf8"),
    renderSystemSection(result.entries, systemName()),
    result.entries.length,
  );
  const tooLarge = sizeProblem(text);
  if (tooLarge !== undefined) throw new NoticesError(tooLarge);
  // The file must not name a folder of the build machine.
  const path = pathInText(text, [root, homedir(), appDir]);
  if (path !== undefined)
    throw new NoticesError(`the notices of the AppImage name the path ${path}`);
  writeFileSync(file, text);
  log(
    `wrote the notices of ${result.entries.length} system packages into ${NOTICES_FILE} of the AppDir`,
  );
}
