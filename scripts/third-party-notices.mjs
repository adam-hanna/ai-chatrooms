// The licence notices of the third-party code that ships in the app (#605).
//
// Usage: `pnpm notices [--target <Rust target>] [--out <file>]`.
//
// The script writes one text file, THIRD-PARTY-NOTICES.txt, with the name, the
// version, the licence and the licence texts of each third-party package that
// ships in the app:
//
// - The Rust crates in the program of the target (the host of `rustc` when no
//   target is given): `cargo tree --target <target> -e normal,no-proc-macro`
//   from the app crate, with the features that the release build uses. A build
//   dependency and a procedural macro run only at build time, and their code is
//   not in the program, so the list does not have them. `cargo metadata` gives
//   the folder, the licence expression and the authors of each crate.
// - The npm packages in the user interface: the production dependencies of
//   package.json, and each package that they need, from node_modules. Not the
//   dev dependencies.
// - The files of other projects that are copied into the source of the app:
//   the list scripts/notices/vendored.json, each one with its notice file.
//
// The licence text of a package comes from its own files: each file of its
// folder with a name such as LICENSE, LICENCE, COPYING, NOTICE, COPYRIGHT or
// UNLICENSE (also with an extension or a suffix, for example LICENSE-MIT), the
// files of a folder LICENSES, and the `license-file` of a crate. A package
// with no such file gets the standard text of each licence of its expression
// from scripts/notices/texts/<SPDX ID>.txt, and its entry names the authors of
// its package data (with no email address): the standard texts have no
// copyright line.
//
// The script fails, and writes no file, when a package has no licence
// expression, when a package has no licence text and no standard text exists
// for a licence of its expression, or when its expression is not on the allow
// list scripts/notices/allow.json. It checks the three release targets each
// time, also when it writes the file of one target, so that the bundle of the
// CI of a pull request also finds a new licence of Windows or Linux.
//
// The file is the same for the same tree: it has no time, no path of the build
// machine and no data of the person who builds it. The packages are sorted by
// name and version, and two packages with the same text share one copy of it.
//
// The release scripts and `pnpm bundle` run this script first, and then
// `tauri build --config src-tauri/tauri.notices.conf.json`, which puts the file
// in the resources of each package. The release smoke tests check the file
// with `checkNoticesFile`.

import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

/** The name of the file in each package. */
export const NOTICES_FILE = "THIRD-PARTY-NOTICES.txt";

/** The start of the first line of the file. */
export const FIRST_LINE = "Third-party notices of ";

/** The targets of the release workflow (.github/workflows/release.yml). */
export const RELEASE_TARGETS = [
  "aarch64-apple-darwin",
  "x86_64-pc-windows-msvc",
  "x86_64-unknown-linux-gnu",
];

/** The file that the release scripts and `pnpm bundle` give to Tauri. */
export const DEFAULT_OUT = join("src-tauri", "target", "third-party-notices", NOTICES_FILE);

const root = fileURLToPath(new URL("..", import.meta.url));
const DATA = join(root, "scripts", "notices");

const LICENCE_FILE = /^(licen[cs]e|copying|notice|copyright|unlicense)([-._].*)?$/i;
const LICENCE_FOLDER = /^licen[cs]es$/i;
const OPERATORS = new Set(["AND", "OR", "WITH"]);
const WRAP = 80;

export class NoticesError extends Error {}

// ---- Licence expressions and texts ----

/**
 * The expression in one form: the old Cargo form `MIT/Apache-2.0` becomes
 * `MIT OR Apache-2.0`, and each run of spaces one space. The order stays.
 */
export function normalizeExpression(text) {
  return String(text ?? "")
    .replace(/\s*\/\s*/g, " OR ")
    .replace(/\s+/g, " ")
    .trim();
}

/** The SPDX licence IDs of an expression, with no exception after WITH. */
export function licenceIds(expression) {
  const tokens = expression.split(/[\s()]+/).filter((token) => token !== "");
  const ids = [];
  for (let index = 0; index < tokens.length; index += 1) {
    if (tokens[index] === "WITH") {
      index += 1;
    } else if (!OPERATORS.has(tokens[index]) && !ids.includes(tokens[index])) {
      ids.push(tokens[index]);
    }
  }
  return ids;
}

/** A text with LF line ends, no space at the end of a line and no empty first or last line. */
export function cleanText(text) {
  const lines = text
    .replace(/^﻿/, "")
    .replace(/\r\n?/g, "\n")
    .split("\n")
    .map((line) => line.trimEnd());
  while (lines.length > 0 && lines[0] === "") lines.shift();
  while (lines.length > 0 && lines.at(-1) === "") lines.pop();
  return lines.join("\n");
}

/** The name of an author, with no email address and no URL. */
export function authorName(author) {
  const text = typeof author === "string" ? author : (author?.name ?? "");
  return text
    .replace(/<[^>]*>/g, "")
    .replace(/\([^)]*\)/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

function isFile(path) {
  return statSync(path, { throwIfNoEntry: false })?.isFile() ?? false;
}

/**
 * The licence files of a package folder, sorted by name: the files with a
 * licence name, the files of a folder LICENSES, and `extra` (a path in the
 * folder, from the package data). An empty file does not count.
 */
export function licenceFiles(folder, extra) {
  const names = new Set();
  for (const entry of readdirSync(folder, { withFileTypes: true })) {
    if (entry.isFile() && LICENCE_FILE.test(entry.name)) {
      names.add(entry.name);
    } else if (entry.isDirectory() && LICENCE_FOLDER.test(entry.name)) {
      for (const inner of readdirSync(join(folder, entry.name), { withFileTypes: true })) {
        if (inner.isFile()) names.add(`${entry.name}/${inner.name}`);
      }
    }
  }
  if (typeof extra === "string" && extra !== "") {
    const name = extra.replace(/\\/g, "/").replace(/^\.\//, "");
    if (!name.split("/").includes("..") && isFile(join(folder, name))) names.add(name);
  }
  return [...names]
    .sort(compareText)
    .map((name) => ({ name, text: cleanText(readFileSync(join(folder, name), "utf8")) }))
    .filter((file) => file.text !== "");
}

function compareText(a, b) {
  return a < b ? -1 : a > b ? 1 : 0;
}

function comparePackages(a, b) {
  return compareText(a.name, b.name) || compareText(a.version, b.version);
}

// ---- The packages ----

/**
 * The crates of the program from the output of `cargo tree --prefix none
 * --format {p}` and the JSON of `cargo metadata`. The members of the
 * workspace are the app itself and are not in the list.
 */
export function cratesOf(treeOutput, metadata) {
  const members = new Set(metadata.workspace_members);
  const seen = new Set();
  const crates = [];
  for (const line of treeOutput.split(/\r?\n/)) {
    const match = /^(\S+) v(\S+)/.exec(line.trim());
    if (match === null || seen.has(`${match[1]}@${match[2]}`)) continue;
    seen.add(`${match[1]}@${match[2]}`);
    const found = metadata.packages.filter((p) => p.name === match[1] && p.version === match[2]);
    if (found.length !== 1) {
      throw new NoticesError(
        `cargo metadata has ${found.length} packages ${match[1]} ${match[2]}, not one`,
      );
    }
    const crate = found[0];
    if (members.has(crate.id)) continue;
    crates.push({
      kind: "crate",
      name: crate.name,
      version: crate.version,
      license: crate.license ?? "",
      folder: dirname(crate.manifest_path),
      extraFile: crate.license_file ?? undefined,
      authors: crate.authors ?? [],
    });
  }
  return crates.sort(comparePackages);
}

function npmLicence(manifest) {
  if (typeof manifest.license === "string") return manifest.license;
  if (typeof manifest.license?.type === "string") return manifest.license.type;
  if (Array.isArray(manifest.licenses)) {
    return manifest.licenses.map((entry) => entry?.type ?? entry).join(" OR ");
  }
  return "";
}

/** The folder of the package `name` as Node finds it from `from`, or undefined. */
function findPackage(name, from) {
  let folder = from;
  for (;;) {
    const candidate = join(folder, "node_modules", ...name.split("/"));
    if (existsSync(join(candidate, "package.json"))) return realpathSync(candidate);
    const parent = dirname(folder);
    if (parent === folder) return undefined;
    folder = parent;
  }
}

/**
 * The npm packages of the user interface: the `dependencies` of the
 * package.json in `projectRoot`, and the `dependencies` and the installed
 * `optionalDependencies` of each of them, from node_modules.
 */
export function npmPackagesOf(projectRoot) {
  const top = JSON.parse(readFileSync(join(projectRoot, "package.json"), "utf8"));
  const packages = new Map();
  const queue = Object.keys(top.dependencies ?? {}).map((name) => ({
    name,
    from: projectRoot,
    optional: false,
    by: "package.json",
  }));
  for (const name of Object.keys(top.optionalDependencies ?? {})) {
    queue.push({ name, from: projectRoot, optional: true, by: "package.json" });
  }
  while (queue.length > 0) {
    const { name, from, optional, by } = queue.shift();
    const folder = findPackage(name, from);
    if (folder === undefined) {
      if (optional) continue;
      throw new NoticesError(`the npm package ${name} (a dependency of ${by}) is not installed`);
    }
    if (packages.has(folder)) continue;
    const manifest = JSON.parse(readFileSync(join(folder, "package.json"), "utf8"));
    const authors = [manifest.author, ...(manifest.contributors ?? [])].filter(Boolean);
    packages.set(folder, {
      kind: "npm",
      name: manifest.name ?? name,
      version: manifest.version ?? "",
      license: npmLicence(manifest),
      folder,
      extraFile: /^SEE LICEN[CS]E IN (.+)$/i.exec(npmLicence(manifest))?.[1],
      authors,
    });
    const label = `${manifest.name ?? name} ${manifest.version ?? ""}`.trim();
    for (const dep of Object.keys(manifest.dependencies ?? {})) {
      queue.push({ name: dep, from: folder, optional: false, by: label });
    }
    for (const dep of Object.keys(manifest.optionalDependencies ?? {})) {
      queue.push({ name: dep, from: folder, optional: true, by: label });
    }
  }
  return [...packages.values()].sort(comparePackages);
}

/**
 * The files of other projects in the source of the app, from the entries of
 * scripts/notices/vendored.json. Each entry has `name`, `license`, `source`
 * (the file of the repository with the code), `origin` (where the code comes
 * from), `notice` (the file of the repository with the licence notice) and
 * `use` (how the source file uses the code), and can have a `version`.
 */
export function vendoredOf(projectRoot, entries) {
  return entries
    .map((entry) => {
      for (const key of ["name", "license", "source", "origin", "notice", "use"]) {
        if (typeof entry[key] !== "string" || entry[key] === "") {
          throw new NoticesError(`an entry of vendored.json has no ${key}`);
        }
      }
      if (!existsSync(join(projectRoot, entry.source))) {
        throw new NoticesError(
          `vendored.json names ${entry.source}, which does not exist: remove its entry`,
        );
      }
      const noticePath = join(projectRoot, entry.notice);
      if (!existsSync(noticePath)) {
        throw new NoticesError(`the notice file ${entry.notice} of ${entry.name} does not exist`);
      }
      return {
        kind: "vendored",
        name: entry.name,
        version: entry.version ?? "",
        license: entry.license,
        source: entry.source,
        use: entry.use,
        origin: entry.origin,
        files: [{ name: entry.notice, text: cleanText(readFileSync(noticePath, "utf8")) }],
        authors: [],
      };
    })
    .sort(comparePackages);
}

// ---- The check and the text ----

/**
 * Finds the licence texts of each package and checks each one against the
 * allow list. Returns `{ entries, problems, waiting, used }`: `problems` is
 * empty when each package passes, `waiting` names each package whose
 * expression waits for a decision of the owner, and `used` holds each
 * expression of the packages.
 */
export function checkPackages(packages, allow, standardTexts) {
  const allowed = new Set(allow.allowed);
  const waitFor = new Set((allow.waitForOwner ?? []).map((entry) => entry.expression));
  const problems = [];
  const waiting = [];
  const used = new Set();
  const entries = packages.map((pkg) => {
    const label = `${pkg.kind} ${pkg.name} ${pkg.version}`;
    const expression = normalizeExpression(pkg.license);
    const entry = { ...pkg, expression, texts: [], authorsNote: undefined };
    if (expression === "") {
      problems.push(`${label} has no licence expression`);
      return entry;
    }
    used.add(expression);
    if (waitFor.has(expression)) {
      waiting.push(`${label}: ${expression}`);
    } else if (!allowed.has(expression)) {
      problems.push(
        `${label} has the licence "${expression}", which is not on the allow list scripts/notices/allow.json`,
      );
    }
    const files = pkg.files ?? licenceFiles(pkg.folder, pkg.extraFile);
    if (files.length > 0) {
      entry.texts = files.map((file) => file.text);
      return entry;
    }
    for (const id of licenceIds(expression)) {
      const text = standardTexts[id];
      if (text === undefined) {
        problems.push(
          `${label} has no licence file, and scripts/notices/texts/ has no standard text for ${id}`,
        );
      } else {
        entry.texts.push(text);
      }
    }
    const names = [...new Set(pkg.authors.map(authorName).filter((name) => name !== ""))];
    entry.authorsNote =
      names.length > 0
        ? `No licence file in the package. Authors from its package data: ${names.join(", ")}.`
        : "No licence file in the package, and its package data names no author.";
    return entry;
  });
  return { entries, problems, waiting, used };
}

/**
 * The words after `prefix`, in lines of at most 80 characters (a longer word
 * gets a line of its own). Each next line starts with `indent`.
 */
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

/** The items with a comma after each one but the last. */
function commaList(items) {
  return items.map((item, index) => (index < items.length - 1 ? `${item},` : item));
}

const SECTIONS = [
  { kind: "crate", title: "Rust crates in the program", what: "crate" },
  { kind: "npm", title: "npm packages in the user interface", what: "npm" },
  { kind: "vendored", title: "Files of other projects in the source of the app", what: "file" },
];

/** The text of the file. */
export function renderNotices({ product, version, target, entries }) {
  const ids = new Map();
  const users = [];
  const sections = SECTIONS.map((section) => ({
    ...section,
    entries: entries.filter((entry) => entry.kind === section.kind),
  }));
  for (const section of sections) {
    for (const entry of section.entries) {
      entry.textIds = [];
      for (const text of entry.texts) {
        if (!ids.has(text)) {
          ids.set(text, ids.size + 1);
          users.push([]);
        }
        const id = ids.get(text);
        if (!entry.textIds.includes(id)) {
          entry.textIds.push(id);
          users[id - 1].push(`${section.what} ${entry.name} ${entry.version}`.trim());
        }
      }
    }
  }

  const out = [
    `${FIRST_LINE}${product} ${version} (Rust target ${target})`,
    "",
    `${product} contains code of the projects below. Each project keeps its own`,
    "licence. The first part gives the name, the version and the licence of each",
    "project. The second part gives the licence texts and the notices of the",
    "projects. A project with no licence file in its package names its authors,",
    "and has the standard text of its licence.",
    "",
  ];
  for (const section of sections) {
    out.push(`${section.title}: ${section.entries.length}`);
  }
  for (const section of sections) {
    out.push("", `== ${section.title} ==`);
    for (const entry of section.entries) {
      out.push("", `${entry.name} ${entry.version}`.trim(), `  Licence: ${entry.expression}`);
      if (entry.source !== undefined) {
        out.push(`  File: ${entry.source}`, `  From: ${entry.origin}`);
        out.push(wrap("  Use:", entry.use.split(" "), "       "));
      }
      if (entry.authorsNote !== undefined) {
        out.push(wrap("  Note:", entry.authorsNote.split(" "), "        "));
      }
      out.push(`  Texts: ${entry.textIds.join(", ")}`);
    }
  }
  out.push("", "== Licence texts ==");
  for (const [text, id] of ids) {
    out.push(
      "",
      `---- Text ${id} ----`,
      wrap("Used by:", commaList(users[id - 1]), "  "),
      "",
      text,
    );
  }
  return `${out.join("\n")}\n`;
}

/**
 * Checks a notices file of a package: it exists, has the first line of this
 * script, and lists at least one crate and one npm package. Returns an error
 * text, or undefined when the file passes.
 */
export function checkNoticesFile(path) {
  if (!existsSync(path)) return `the package has no ${NOTICES_FILE} at ${path}`;
  const text = readFileSync(path, "utf8");
  if (!text.startsWith(FIRST_LINE)) return `${path} does not start with "${FIRST_LINE}"`;
  for (const section of SECTIONS.slice(0, 2)) {
    const count = Number(new RegExp(`^${section.title}: (\\d+)$`, "m").exec(text)?.[1] ?? 0);
    if (!(count > 0)) return `${path} lists no ${section.title}`;
  }
  return undefined;
}

// ---- The command line ----

function run(command, args) {
  const result = spawnSync(command, args, {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  });
  if (result.error || result.status !== 0) {
    throw new NoticesError(
      `${command} ${args.join(" ")} failed: ${result.error?.message ?? result.stderr.trim()}`,
    );
  }
  return result.stdout;
}

function readStandardTexts() {
  const folder = join(DATA, "texts");
  const texts = {};
  for (const name of readdirSync(folder)) {
    if (name.endsWith(".txt")) {
      texts[name.slice(0, -4)] = cleanText(readFileSync(join(folder, name), "utf8"));
    }
  }
  return texts;
}

function hostTarget() {
  const host = /^host: (\S+)$/m.exec(run("rustc", ["-vV"]))?.[1];
  if (host === undefined) throw new NoticesError("rustc -vV names no host");
  return host;
}

export function main(argv) {
  const log = (line) => console.log(`third-party-notices: ${line}`);
  try {
    const { values } = parseArgs({
      args: argv.filter((arg) => arg !== "--"),
      options: { target: { type: "string" }, out: { type: "string" } },
      strict: true,
    });
    const target = values.target ?? hostTarget();
    const out = resolve(root, values.out ?? DEFAULT_OUT);
    const manifest = join("src-tauri", "Cargo.toml");
    const metadata = JSON.parse(
      run("cargo", ["metadata", "--format-version", "1", "--locked", "--manifest-path", manifest]),
    );
    const app = metadata.packages.find((p) => p.id === metadata.resolve?.root);
    if (app === undefined) throw new NoticesError("cargo metadata names no root package");
    const tauri = JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"));
    const allow = JSON.parse(readFileSync(join(DATA, "allow.json"), "utf8"));
    const vendored = JSON.parse(readFileSync(join(DATA, "vendored.json"), "utf8"));
    const standardTexts = readStandardTexts();
    const shared = [...npmPackagesOf(root), ...vendoredOf(root, vendored.files)];

    const targets = [target, ...RELEASE_TARGETS.filter((other) => other !== target)];
    const problems = new Set();
    const waiting = new Set();
    const used = new Set();
    let written;
    for (const each of targets) {
      const tree = run("cargo", [
        "tree",
        "--locked",
        "--manifest-path",
        manifest,
        "--package",
        `${app.name}@${app.version}`,
        "--target",
        each,
        "--edges",
        "normal,no-proc-macro",
        "--prefix",
        "none",
        "--format",
        "{p}",
      ]);
      const crates = cratesOf(tree, metadata);
      const result = checkPackages([...crates, ...shared], allow, standardTexts);
      for (const problem of result.problems) problems.add(problem);
      for (const line of result.waiting) waiting.add(line);
      for (const expression of result.used) used.add(expression);
      if (each === target) {
        written = { entries: result.entries, crates: crates.length };
      }
    }
    for (const line of waiting) {
      log(`WAITS FOR THE OWNER (scripts/notices/allow.json, waitForOwner): ${line}`);
    }
    const listed = [...allow.allowed, ...(allow.waitForOwner ?? []).map((e) => e.expression)];
    for (const expression of listed.filter((e) => !used.has(e))) {
      log(`no package has the listed licence "${expression}": remove it from allow.json`);
    }
    if (problems.size > 0) {
      for (const problem of problems) log(`FAIL: ${problem}`);
      return 1;
    }

    const text = renderNotices({
      product: tauri.productName,
      version: app.version,
      target,
      entries: written.entries,
    });
    // The file must not name a folder of this machine.
    for (const path of [root.replace(/[\\/]+$/, ""), homedir()]) {
      if (path.length > 1 && text.includes(path)) {
        throw new NoticesError(`the text names the path ${path}`);
      }
    }
    mkdirSync(dirname(out), { recursive: true });
    writeFileSync(out, text);
    const counts = SECTIONS.map(
      (s) => `${written.entries.filter((e) => e.kind === s.kind).length} ${s.what}`,
    );
    log(`wrote ${NOTICES_FILE} for ${target}: ${counts.join(", ")}; checked ${targets.join(", ")}`);
    return 0;
  } catch (error) {
    if (error instanceof NoticesError || error?.code?.startsWith?.("ERR_PARSE_ARGS")) {
      log(`FAIL: ${error.message}`);
      return 1;
    }
    throw error;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  process.exitCode = main(process.argv.slice(2));
}
