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
// - The code of other projects that the app copies into its source, or that
//   the build adds: the list scripts/notices/vendored.json, each one with its
//   notice file.
// - The Rust standard library, which the compiler puts in the program.
//
// The licence text of a package comes from its own files: each file of its
// folder with a name such as LICENSE, LICENCE, COPYING, NOTICE, COPYRIGHT or
// UNLICENSE (also with an extension or a suffix, for example LICENSE-MIT, but
// not a file of code such as copying.rs), the files of a folder LICENSES, and
// the `license-file` of a crate. A package with no such file gets the standard
// text of each licence of its expression from scripts/notices/texts/<SPDX
// ID>.txt, and its entry names the authors of its package data (with no email
// address): the standard texts have no copyright line.
//
// The files with a licence name in the subfolders of a package are also in the
// file, under their path in the package: for example the code of another
// project that a crate copied into a subfolder. Each subfolder counts, but a
// folder that a rule of scripts/notices/skip.json leaves out (each rule has its
// reason and its review). The script finds the licence of each such text. A
// licence that the expression of the package does not name must be on the
// allow list by itself. A text with no licence that the script knows does not
// stop the script: it prints the text, for a review.
//
// The script fails, and writes no file, when a package has no licence
// expression, when a package has no licence text and no standard text exists
// for a licence of its expression, when its expression is not on the allow
// list scripts/notices/allow.json, or when a text of a subfolder has a licence
// that is not allowed. It checks the three release targets each time, also
// when it writes the file of one target, so that the bundle of the CI of a
// pull request also finds a new licence of Windows or Linux. cargo thus needs
// the source of each crate of the three targets: a machine that built only for
// its own target needs the network one time.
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
// A file of code or of data with a licence name, for example copying.rs or
// license.yml, is not a licence text.
const CODE_FILE =
  /\.(c|cc|cjs|cpp|css|cts|go|h|hpp|html?|java|js|json|jsx|map|mjs|mts|py|rs|sh|swift|toml|ts|tsx|ya?ml)$/i;
const LICENCE_FOLDER = /^licen[cs]es$/i;
// Folders in a package folder that are not a part of the package.
const NOT_IN_PACKAGE = new Set([".git", "node_modules"]);

/** The text that tells what to do when cargo cannot read a crate source. */
export const FETCH_HINT =
  "The script needs the source of each crate of the three release targets, also of the targets that this machine does not build. When a source is missing, run `pnpm notices` one time with the network: cargo then downloads the sources.";

/** The licences whose entry also tells where the source of the package is (MPL-2.0, section 3.2(a)). */
const SOURCE_LICENCES = new Set(["MPL-2.0"]);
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

/** True for the name of a licence file: a licence name, and not a file of code. */
export function isLicenceName(name) {
  return LICENCE_FILE.test(name) && !CODE_FILE.test(name);
}

/**
 * The licence files of a package folder. First the files of the package
 * itself, sorted by name: the files with a licence name in the folder, the
 * files of a folder LICENSES, and `extra` (a path in the folder, from the
 * package data). Then the files with a licence name in the subfolders, sorted
 * by path, with `nested: true`. `skip` holds the paths of the subfolders to
 * leave out (from scripts/notices/skip.json). The walk does not follow a
 * symbolic link and does not go into node_modules or .git. An empty file does
 * not count.
 */
export function licenceFiles(folder, extra, skip = []) {
  const own = new Set();
  const nested = new Set();
  const skipped = new Set(skip.map((path) => path.replace(/\\/g, "/").replace(/\/+$/, "")));
  for (const entry of readdirSync(folder, { withFileTypes: true })) {
    if (entry.isFile() && isLicenceName(entry.name)) {
      own.add(entry.name);
    } else if (entry.isDirectory() && LICENCE_FOLDER.test(entry.name)) {
      for (const inner of readdirSync(join(folder, entry.name), { withFileTypes: true })) {
        if (inner.isFile()) own.add(`${entry.name}/${inner.name}`);
      }
    }
  }
  if (typeof extra === "string" && extra !== "") {
    const name = extra.replace(/\\/g, "/").replace(/^\.\//, "");
    if (!name.split("/").includes("..") && isFile(join(folder, name))) own.add(name);
  }
  const walk = (relative) => {
    for (const entry of readdirSync(join(folder, relative), { withFileTypes: true })) {
      const path = relative === "" ? entry.name : `${relative}/${entry.name}`;
      if (entry.isDirectory()) {
        const top = relative === "" && LICENCE_FOLDER.test(entry.name);
        if (!top && !NOT_IN_PACKAGE.has(entry.name) && !skipped.has(path)) walk(path);
      } else if (relative !== "" && entry.isFile() && isLicenceName(entry.name)) {
        if (!own.has(path)) nested.add(path);
      }
    }
  };
  walk("");
  const read = (names, isNested) =>
    [...names]
      .sort(compareText)
      .map((name) => ({
        name,
        text: cleanText(readFileSync(join(folder, name), "utf8")),
        nested: isNested,
      }))
      .filter((file) => file.text !== "");
  return [...read(own, false), ...read(nested, true)];
}

// The marks of the licence texts that the script knows. A text can have more
// than one licence.
const KNOWN_TEXTS = [
  ["Apache-2.0", /apache license,? version 2\.0/],
  ["MIT", /permission is hereby granted, free of charge, to any person obtaining a copy/],
  ["ISC", /permission to use, copy, modify, and\/or distribute this software for any purpose/],
  ["BSD-3-Clause", /redistribution and use in source and binary forms.*neither the name/],
  ["Zlib", /altered source versions must be plainly marked as such/],
  ["Unicode-3.0", /unicode license v3/],
  ["Unicode-DFS-2016", /unicode, inc\. license agreement - data files and software/],
  ["MPL-2.0", /mozilla public license,? (version|v\.) ?2\.0/],
  ["GPL", /gnu (affero |lesser |library )?general public license/],
];

/**
 * The licences of a licence text, from the marks of the texts that the script
 * knows. Empty when the script does not know the text. "GPL" stands for each
 * GNU licence, and is never on the allow list.
 */
export function classifyText(text) {
  const flat = text.toLowerCase().replace(/\s+/g, " ");
  const ids = KNOWN_TEXTS.filter(([, mark]) => mark.test(flat)).map(([id]) => id);
  if (ids.includes("BSD-3-Clause")) return ids;
  return /redistribution and use in source and binary forms/.test(flat)
    ? [...ids, "BSD-2-Clause"]
    : ids;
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
    if (!isFile(crate.manifest_path)) {
      throw new NoticesError(
        `the source of the crate ${crate.name} ${crate.version} is missing. ${FETCH_HINT}`,
      );
    }
    crates.push({
      kind: "crate",
      name: crate.name,
      version: crate.version,
      license: crate.license ?? "",
      folder: dirname(crate.manifest_path),
      extraFile: crate.license_file ?? undefined,
      authors: crate.authors ?? [],
      repository: crate.repository ?? undefined,
      features: metadata.resolve?.nodes?.find((node) => node.id === crate.id)?.features ?? [],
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
      repository: manifest.repository?.url ?? manifest.repository ?? undefined,
      features: [],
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
 * The code of other projects in the source or the build of the app, from the
 * entries of scripts/notices/vendored.json. Each entry has `name`, `license`,
 * `source` (the file of the repository with the code, or that makes the build
 * add it), `origin` (where the code comes from), `notice` (the file of the
 * repository with the licence notice) and `use` (how the app uses the code),
 * and can have a `version`.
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
        files: [
          { name: entry.notice, text: cleanText(readFileSync(noticePath, "utf8")), nested: false },
        ],
        authors: [],
      };
    })
    .sort(comparePackages);
}

/**
 * The entry of the Rust standard library: the compiler puts its code in the
 * program. `release` is the version of rustc. The entry has the standard
 * texts of its licences and tells where the toolchain keeps its full notices.
 */
export function rustStdEntry(release, standardTexts) {
  return {
    kind: "toolchain",
    name: "Rust standard library",
    version: release,
    license: "MIT OR Apache-2.0",
    files: ["MIT", "Apache-2.0"].map((id) => {
      if (standardTexts[id] === undefined) {
        throw new NoticesError(`scripts/notices/texts/ has no standard text for ${id}`);
      }
      return { name: id, text: standardTexts[id], nested: false };
    }),
    authors: [],
    note: `The compiler puts code of the Rust standard library in the program. The copyright notices of the standard library, also of the code of other projects in it, are in share/doc/rust/COPYRIGHT-library.html of the Rust toolchain ${release}. Its source is at https://github.com/rust-lang/rust/tree/${release}/library.`,
  };
}

// ---- The check and the text ----

/**
 * The subfolders of `pkg` that the rules of scripts/notices/skip.json leave
 * out. A rule names the kind, the name and the version of a package, and a
 * folder. A rule with `unlessFeature` does not apply when the build turns on
 * that feature of the package. Adds each rule that names the package to
 * `usedRules`, and a line to `notes` for each rule that does not apply.
 */
function skippedFolders(pkg, rules, usedRules, notes) {
  const folders = [];
  for (const rule of rules) {
    if (rule.kind !== pkg.kind || rule.name !== pkg.name || rule.version !== pkg.version) continue;
    usedRules.add(rule);
    if (rule.unlessFeature !== undefined && pkg.features.includes(rule.unlessFeature)) {
      notes.push(
        `the skip rule of ${pkg.kind} ${pkg.name} ${pkg.version} for ${rule.folder} does not apply: the build turns on its feature ${rule.unlessFeature}`,
      );
    } else {
      folders.push(rule.folder);
    }
  }
  return folders;
}

/**
 * Finds the licence texts of each package and checks each one against the
 * allow list. `skip` holds the rules of scripts/notices/skip.json, and
 * `cache` (a Map) keeps the files of each folder between two calls. Returns
 * `{ entries, problems, waiting, used, unclassified, notes, usedRules }`:
 * `problems` is empty when each package passes, `waiting` names each package
 * whose expression waits for a decision of the owner, `used` holds each
 * licence that a package has, `unclassified` names each text of a subfolder
 * with no licence that the script knows, and `usedRules` holds each skip rule
 * that names a package.
 */
export function checkPackages(packages, allow, standardTexts, skip = [], cache = new Map()) {
  const allowed = new Set(allow.allowed);
  const waitFor = new Set((allow.waitForOwner ?? []).map((entry) => entry.expression));
  const problems = [];
  const waiting = [];
  const used = new Set();
  const unclassified = [];
  const notes = [];
  const usedRules = new Set();
  const entries = packages.map((pkg) => {
    const label = `${pkg.kind} ${pkg.name} ${pkg.version}`;
    const expression = normalizeExpression(pkg.license);
    const entry = { ...pkg, expression, texts: [], nestedFiles: [], authorsNote: undefined };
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
    let files = pkg.files;
    if (files === undefined) {
      const folders = skippedFolders(pkg, skip, usedRules, notes);
      const key = [pkg.folder, pkg.extraFile ?? "", ...folders].join("\0");
      if (!cache.has(key)) cache.set(key, licenceFiles(pkg.folder, pkg.extraFile, folders));
      files = cache.get(key);
    }
    const named = new Set(licenceIds(expression));
    for (const file of files.filter((each) => each.nested)) {
      entry.nestedFiles.push({ path: file.name, text: file.text });
      const ids = classifyText(file.text);
      if (ids.length === 0) unclassified.push(`${label}: ${file.name}`);
      for (const id of ids) {
        if (named.has(id)) continue;
        used.add(id);
        if (waitFor.has(id)) {
          waiting.push(`${label}: ${id} in ${file.name}`);
        } else if (!allowed.has(id)) {
          problems.push(
            `${label} has the licence ${id} in ${file.name}; its package data does not name it, and the allow list scripts/notices/allow.json does not have it by itself`,
          );
        }
      }
    }
    const own = files.filter((each) => !each.nested);
    if (own.length > 0) {
      entry.texts = own.map((file) => file.text);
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
  return { entries, problems, waiting, used, unclassified, notes, usedRules };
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
  { kind: "toolchain", title: "The Rust standard library in the program", what: "toolchain" },
  { kind: "npm", title: "npm packages in the user interface", what: "npm" },
  {
    kind: "vendored",
    title: "Code of other projects in the source or the build of the app",
    what: "code",
  },
];

/** The page of a package in its registry. */
function registryPage(entry) {
  if (entry.kind === "crate") return `https://crates.io/crates/${entry.name}/${entry.version}`;
  if (entry.kind === "npm") return `https://www.npmjs.com/package/${entry.name}/v/${entry.version}`;
  return undefined;
}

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
      const user = `${section.what} ${entry.name} ${entry.version}`.trim();
      const idOf = (text) => {
        if (!ids.has(text)) {
          ids.set(text, ids.size + 1);
          users.push([]);
        }
        const id = ids.get(text);
        if (!users[id - 1].includes(user)) users[id - 1].push(user);
        return id;
      };
      entry.textIds = [];
      for (const text of entry.texts) {
        const id = idOf(text);
        if (!entry.textIds.includes(id)) entry.textIds.push(id);
      }
      entry.nestedIds = (entry.nestedFiles ?? []).map((file) => ({
        path: file.path,
        id: idOf(file.text),
      }));
    }
  }

  const out = [
    `${FIRST_LINE}${product} ${version} (Rust target ${target})`,
    "",
    `${product} contains code of the projects below. Each project keeps its own`,
    "licence. The first part gives the name, the version and the licence of each",
    "project. The second part gives the licence texts and the notices of the",
    "projects. A project with no licence file in its package names its authors,",
    "and has the standard text of its licence. A licence file in a subfolder of a",
    "package is under its path in the package.",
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
      if (licenceIds(entry.expression).some((id) => SOURCE_LICENCES.has(id))) {
        const places = [entry.repository, registryPage(entry)].filter(Boolean);
        out.push(`  Source: ${places.join("\n          ")}`);
      }
      for (const note of [entry.authorsNote, entry.note].filter(Boolean)) {
        out.push(wrap("  Note:", note.split(" "), "        "));
      }
      if (entry.textIds.length > 0) out.push(`  Texts: ${entry.textIds.join(", ")}`);
      if (entry.nestedIds.length > 0) {
        out.push("  Texts in subfolders:");
        for (const { path, id } of entry.nestedIds) out.push(`    ${path}: ${id}`);
      }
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
  for (const section of SECTIONS.filter((s) => s.kind === "crate" || s.kind === "npm")) {
    const count = Number(new RegExp(`^${section.title}: (\\d+)$`, "m").exec(text)?.[1] ?? 0);
    if (!(count > 0)) return `${path} lists no ${section.title}`;
  }
  return undefined;
}

// ---- The command line ----

function run(command, args, hint) {
  const result = spawnSync(command, args, {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  });
  if (result.error || result.status !== 0) {
    const why = result.error?.message ?? result.stderr.trim();
    throw new NoticesError(
      `${command} ${args.join(" ")} failed: ${why}${hint === undefined ? "" : `\n${hint}`}`,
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

/** The host target and the version of rustc, from the text of `rustc -vV`. */
export function rustcInfo(text) {
  const host = /^host: (\S+)$/m.exec(text)?.[1];
  const release = /^release: (\S+)$/m.exec(text)?.[1];
  if (host === undefined || release === undefined) {
    throw new NoticesError("rustc -vV names no host or no release");
  }
  return { host, release };
}

/**
 * The targets that one run checks: the target of the file first, then each
 * other release target. Each run checks each release target.
 */
export function targetsToCheck(target) {
  return [target, ...RELEASE_TARGETS.filter((other) => other !== target)];
}

/**
 * The arguments of `cargo tree` for the crates in the program of `target`:
 * each depth, the normal dependencies with no procedural macro, and the
 * features of a build of the app crate `pkg` (`name@version`).
 */
export function cargoTreeArgs(manifest, pkg, target) {
  return [
    "tree",
    "--locked",
    "--manifest-path",
    manifest,
    "--package",
    pkg,
    "--target",
    target,
    "--edges",
    "normal,no-proc-macro",
    "--prefix",
    "none",
    "--format",
    "{p}",
  ];
}

/**
 * The lines for each package that waits for the owner. In a run of GitHub
 * Actions (`GITHUB_ACTIONS=true`), each one also comes as a `::warning::` line,
 * so that the summary of the run shows it.
 */
export function ownerLines(waiting, env) {
  const lines = [];
  for (const line of waiting) {
    const text = `WAITS FOR THE OWNER (scripts/notices/allow.json, waitForOwner): ${line}`;
    lines.push(`third-party-notices: ${text}`);
    if (env.GITHUB_ACTIONS === "true") lines.push(`::warning title=Third-party notices::${text}`);
  }
  return lines;
}

/** The first of `paths` (folders of this machine) that the text names, or undefined. */
export function pathInText(text, paths) {
  return paths
    .map((path) => path.replace(/[\\/]+$/, ""))
    .find((path) => path.length > 1 && text.includes(path));
}

export function main(argv, env = process.env) {
  const log = (line) => console.log(`third-party-notices: ${line}`);
  try {
    const { values } = parseArgs({
      args: argv.filter((arg) => arg !== "--"),
      options: { target: { type: "string" }, out: { type: "string" } },
      strict: true,
    });
    const rustc = rustcInfo(run("rustc", ["-vV"]));
    const target = values.target ?? rustc.host;
    const out = resolve(root, values.out ?? DEFAULT_OUT);
    const manifest = join("src-tauri", "Cargo.toml");
    const metadata = JSON.parse(
      run(
        "cargo",
        ["metadata", "--format-version", "1", "--locked", "--manifest-path", manifest],
        FETCH_HINT,
      ),
    );
    const app = metadata.packages.find((p) => p.id === metadata.resolve?.root);
    if (app === undefined) throw new NoticesError("cargo metadata names no root package");
    const tauri = JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"));
    const allow = JSON.parse(readFileSync(join(DATA, "allow.json"), "utf8"));
    const vendored = JSON.parse(readFileSync(join(DATA, "vendored.json"), "utf8"));
    const skip = JSON.parse(readFileSync(join(DATA, "skip.json"), "utf8")).folders;
    const standardTexts = readStandardTexts();
    const shared = [
      rustStdEntry(rustc.release, standardTexts),
      ...npmPackagesOf(root),
      ...vendoredOf(root, vendored.files),
    ];

    const targets = targetsToCheck(target);
    const problems = new Set();
    const waiting = new Set();
    const used = new Set();
    const unclassified = new Set();
    const notes = new Set();
    const usedRules = new Set();
    const cache = new Map();
    let written;
    for (const each of targets) {
      const tree = run(
        "cargo",
        cargoTreeArgs(manifest, `${app.name}@${app.version}`, each),
        FETCH_HINT,
      );
      const crates = cratesOf(tree, metadata);
      const result = checkPackages([...crates, ...shared], allow, standardTexts, skip, cache);
      for (const problem of result.problems) problems.add(problem);
      for (const line of result.waiting) waiting.add(line);
      for (const expression of result.used) used.add(expression);
      for (const line of result.unclassified) unclassified.add(line);
      for (const line of result.notes) notes.add(line);
      for (const rule of result.usedRules) usedRules.add(rule);
      if (each === target) {
        written = { entries: result.entries, crates: crates.length };
      }
    }
    for (const line of ownerLines(waiting, env)) console.log(line);
    for (const line of unclassified) {
      log(`NO KNOWN LICENCE in this text of a subfolder; review it (the run goes on): ${line}`);
    }
    for (const line of notes) log(line);
    const listed = [...allow.allowed, ...(allow.waitForOwner ?? []).map((e) => e.expression)];
    for (const expression of listed.filter((e) => !used.has(e))) {
      log(`no package has the listed licence "${expression}": remove it from allow.json`);
    }
    for (const rule of skip.filter((r) => !usedRules.has(r))) {
      log(
        `no package is ${rule.kind} ${rule.name} ${rule.version}: remove its rule from skip.json`,
      );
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
    const path = pathInText(text, [root, homedir()]);
    if (path !== undefined) throw new NoticesError(`the text names the path ${path}`);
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
