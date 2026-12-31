// The licence notices of the third-party code that ships in the app (#605).
//
// Usage: `pnpm notices [--target <Rust target>] [--out <file>]`, or
// `pnpm notices --check <desktop|phone|all>` (checks, writes no file).
//
// The script writes one text file, THIRD-PARTY-NOTICES.txt, with the name, the
// version, the licence and the licence texts of each third-party package that
// ships in the app. It writes the file of the desktop app
// (src-tauri/Cargo.toml), or the file of the phone app (mobile/src-tauri,
// #611) for an Android or iOS target. The phone crate has its own lock file,
// so the script reads it with its own `cargo metadata`.
//
// - The Rust crates in the program of the target (the host of `rustc` when no
//   target is given): `cargo tree --target <target> -e normal,no-proc-macro`
//   from the app crate, with the features that the release build uses. A build
//   dependency and a procedural macro run only at build time, and their code is
//   not in the program, so the list does not have them. `cargo metadata` gives
//   the folder, the licence expression and the authors of each crate. The
//   crates of the two workspaces (the desktop app, the shared crate
//   src-tauri/remote and the phone app) are the app itself, and are not in
//   the list.
// - The npm packages in the user interface: the production dependencies of
//   package.json, and each package that they need, from node_modules. Not the
//   dev dependencies. The phone UI is the same UI with the phone files of
//   src/phone/ (vite.config.ts), so the phone file has the same list.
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
// reason and its review). The script finds the licence of each such text, from
// its `SPDX-License-Identifier:` lines and from the marks of the texts that it
// knows. A licence that the expression of the package does not name must be
// on the allow list by itself. A text with no licence that the script knows,
// or a text that is longer than the known texts of its licences, stops the
// script, unless an entry of scripts/notices/accept.json (with its review)
// names the text and its licence.
//
// The files with a licence name at the top of a package are checked too
// (#607): a text whose licence the package data does not name, a text with no
// licence that the script knows, and a text that is longer than the known
// texts of its licences stop the script, unless an entry of accept.json names
// the text. The entry must name each licence that the script finds in the
// text; a licence of the entry that the package data does not name must be on
// the allow list by itself. An entry can name the licences that the text only
// mentions (`mentions`), and can mark a text that covers no code of the
// program (`notInProgram`; each run prints it as a warning). The texts of the
// repository (scripts/notices/vendored.json, the standard texts) are not
// checked here: they have their review in the repository.
//
// The notices of the system libraries in the AppImage are in
// scripts/appimage-notices.mjs.
//
// The walk and the file have bounds (LIMITS): over a bound the script fails.
//
// The script fails, and writes no file, when a package has no licence
// expression, when a package has no licence text and no standard text exists
// for a licence of its expression, when its expression is not on the allow
// list scripts/notices/allow.json, or when a text of a subfolder has a licence
// that is not allowed. The file of a desktop target checks the three desktop
// targets, also when it writes the file of one target, so that the bundle of
// the CI of a pull request also finds a new licence of Windows or Linux. The
// file of a phone target checks only that target (#611). So a licence of one
// app never stops the build of the other app. `--check <desktop|phone|all>`
// checks each release target of the app (or of both) and writes no file:
// the job `phone` of ci.yml runs `--check phone`, so that a pull request
// that changes the phone sees a licence fault of the phone early. cargo thus
// needs the source of each crate of these targets: a machine that built only
// for its own target needs the network one time.
//
// A run that checks each release target of an app also warns about each
// entry of the data files that no package of those targets uses, when the
// entry is only for that app (a crate of the lock file of that app only, by
// scripts/notices/*.json). An entry for both apps (an npm package, a licence
// expression of allowed, a crate of both lock files) gets the warning only
// from `--check all`.
//
// The file is the same for the same tree: it has no time, no path of the build
// machine and no data of the person who builds it. The packages are sorted by
// name and version, and two packages with the same text share one copy of it.
//
// The release scripts and `pnpm bundle` run this script first, and then
// `tauri build --config src-tauri/tauri.notices.conf.json`, which puts the file
// in the resources of each package. The release smoke tests check the file
// with `checkNoticesFile`. The phone builds run it with the target of the
// build, and then `tauri android build` or `tauri ios build` with
// `--config src-tauri/tauri.notices.conf.json` of mobile/: the file goes into
// the .apk and the .ipa, and the build script of the phone crate puts its
// text in the program for the screen "This phone". mobile/scripts/check-apk.sh
// and check-ipa.sh check both.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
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
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { readLibraries } from "./android-libraries.mjs";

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

/** The release targets of the phone app (the jobs `android` and `ios` of release.yml). */
export const PHONE_TARGETS = ["aarch64-linux-android", "aarch64-apple-ios"];

/** The file that the release scripts and `pnpm bundle` give to Tauri. */
export const DEFAULT_OUT = join("src-tauri", "target", "third-party-notices", NOTICES_FILE);

/**
 * The file of the phone builds. `mobile/src-tauri/tauri.notices.conf.json`
 * gives it to Tauri, and `mobile/src-tauri/build.rs` reads it.
 */
export const PHONE_OUT = join("mobile", "src-tauri", "target", "third-party-notices", NOTICES_FILE);

/**
 * The two apps: the Cargo manifest of the app crate, the Tauri configuration
 * (the product name), the default file, the release targets, and the words
 * after the product name in the file.
 */
export const APPS = {
  desktop: {
    name: "desktop",
    manifest: join("src-tauri", "Cargo.toml"),
    config: join("src-tauri", "tauri.conf.json"),
    out: DEFAULT_OUT,
    targets: RELEASE_TARGETS,
    suffix: "",
  },
  phone: {
    name: "phone",
    manifest: join("mobile", "src-tauri", "Cargo.toml"),
    config: join("mobile", "src-tauri", "tauri.conf.json"),
    out: PHONE_OUT,
    targets: PHONE_TARGETS,
    suffix: " phone app",
  },
};

/** True for a Rust target of Android or iOS: its file is the file of the phone app. */
export function isPhoneTarget(target) {
  return /-(linux-android(eabi)?|apple-ios(-sim|-macabi)?)$/.test(target);
}

const root = fileURLToPath(new URL("..", import.meta.url));
const DATA = join(root, "scripts", "notices");

// The first word of a licence file name: LICENSE, LICENCE, COPYING, NOTICE,
// NOTICES, COPYRIGHT, UNLICENSE, THIRD-PARTY-NOTICES, THIRDPARTYNOTICES.
const LICENCE_FILE =
  /^(licen[cs]e|copying|notices?|copyright|unlicense|third[-_]?party([-_]?notices?)?)([-._].*)?$/i;
// A file of code or of data with a licence name, for example copying.rs or
// license.yml, is not a licence text.
const CODE_FILE =
  /\.(c|cc|cjs|cpp|css|cts|go|h|hpp|html?|java|js|json|jsx|map|mjs|mts|py|rs|sh|swift|toml|ts|tsx|ya?ml)$/i;
const LICENCE_FOLDER = /^licen[cs]es$/i;
// Folders in a package folder that are not a part of the package.
const NOT_IN_PACKAGE = new Set([".git", "node_modules"]);

/** The text that tells what to do when cargo cannot read a crate source. */
export const FETCH_HINT =
  "The script needs the source of each crate of the release targets of the desktop app and of the phone app, also of the targets that this machine does not build. When a source is missing, run `pnpm notices` one time with the network: cargo then downloads the sources.";

/**
 * The bounds of one run. Over a bound the script fails, so that a large text
 * fails the build and not the view in the app: the command
 * `third_party_notices` refuses a file over 32 MiB.
 */
export const LIMITS = {
  /** The depth of the folders in one package. */
  depth: 32,
  /** The files and folders in one package. */
  entries: 200_000,
  /** The bytes of one licence file. */
  textBytes: 1024 * 1024,
  /** The bytes of the notices file. */
  outputBytes: 8 * 1024 * 1024,
};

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
 * not count. Over a bound of `limits` (the depth, the count of entries, the
 * size of one file) the function fails.
 */
export function licenceFiles(folder, extra, skip = [], limits = LIMITS) {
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
  let entries = 0;
  const walk = (relative, depth) => {
    if (depth > limits.depth) {
      throw new NoticesError(`the folder ${relative} is deeper than ${limits.depth} folders`);
    }
    for (const entry of readdirSync(join(folder, relative), { withFileTypes: true })) {
      entries += 1;
      if (entries > limits.entries) {
        throw new NoticesError(`the package has more than ${limits.entries} files and folders`);
      }
      const path = relative === "" ? entry.name : `${relative}/${entry.name}`;
      if (entry.isDirectory()) {
        const top = relative === "" && LICENCE_FOLDER.test(entry.name);
        if (!top && !NOT_IN_PACKAGE.has(entry.name) && !skipped.has(path)) walk(path, depth + 1);
      } else if (relative !== "" && entry.isFile() && isLicenceName(entry.name)) {
        if (!own.has(path)) nested.add(path);
      }
    }
  };
  walk("", 0);
  const readText = (name) => {
    const size = statSync(join(folder, name)).size;
    if (size > limits.textBytes) {
      throw new NoticesError(
        `the licence file ${name} has ${size} bytes, over ${limits.textBytes}`,
      );
    }
    return cleanText(readFileSync(join(folder, name), "utf8"));
  };
  const read = (names, isNested) =>
    [...names]
      .sort(compareText)
      .map((name) => ({ name, text: readText(name), nested: isNested }))
      .filter((file) => file.text !== "");
  return [...read(own, false), ...read(nested, true)];
}

// The marks of the licence texts that the script knows, on the text in lower
// case with each run of white space as one space. A text can have more than
// one licence. The IDs of the copyleft families (GPL, EPL, CDDL, EUPL, OSL,
// CC-BY-SA, AFL, GFDL) are names of a family, and never on the allow list.
const KNOWN_TEXTS = [
  ["Apache-2.0", /apache license,? version 2\.0/],
  ["MIT", /permission is hereby granted, free of charge, to any person obtaining a copy/],
  ["ISC", /permission to use, copy, modify, and\/or distribute this software for any purpose/],
  ["BSD-3-Clause", /redistribution and use in source and binary forms.*neither the name/],
  ["Zlib", /altered source versions must be plainly marked as such/],
  ["Unicode-3.0", /unicode license v3/],
  ["Unicode-DFS-2016", /unicode, inc\. license agreement - data files and software/],
  ["MPL-2.0", /mozilla public license,? (version|v\.) ?2\.0|\bmpl[- ]?v?2\b/],
  [
    "GPL",
    /gnu (affero |lesser |library )?general public licen[cs]e|\b(a|l)?gpl[- ]?v?[0-9]|\bgnu (a|l)?gpl\b/,
  ],
  ["GFDL", /gnu free documentation licen[cs]e|\bgfdl\b/],
  ["EPL", /eclipse public licen[cs]e|\bepl[- ]?v?[0-9]/],
  ["CDDL", /common development and distribution licen[cs]e|\bcddl\b/],
  ["EUPL", /european union public licen[cs]e|\beupl\b/],
  ["OSL", /open software licen[cs]e|\bosl[- ]?v?[0-9]/],
  ["CC-BY-SA", /attribution[- ]share ?alike|\bcc[- ]by[- ]sa\b/],
  ["AFL", /academic free licen[cs]e|\bafl[- ]?v?[0-9]/],
  ["APSL", /apple public source licen[cs]e|\bapsl\b/],
  ["BSL-1.0", /boost software license - version 1\.0/],
  ["CC0-1.0", /cc0 1\.0 universal/],
  ["Unlicense", /this is free and unencumbered software released into the public domain/],
  ["CDLA-Permissive-2.0", /community data license agreement - permissive - version 2\.0/],
];

// The sentences of known texts that name a GNU licence as a part of their own
// terms: the LLVM exception to the Apache licence (the GPLv2 of a combined
// work), and the "Secondary License" of the MPL-2.0.
const KNOWN_MENTIONS = [
  /software that is licensed under the gplv2 \("combined software"\)/g,
  /conflicts with the conditions of the gplv2/g,
  /"secondary license" means either the gnu general public license, version 2\.0, the gnu lesser general public license, version 2\.1, the gnu affero general public license, version 3\.0, or any later versions of those licenses\./g,
];

// The longest text of each licence that the script finds by its marks, in
// characters (white space as one space), and the room for the lines of a
// copyright and a title. A longer text can hold one more licence that the
// marks do not find.
const KNOWN_LENGTH = {
  "Apache-2.0": 11_400,
  MIT: 1_200,
  ISC: 900,
  "BSD-2-Clause": 1_400,
  "BSD-3-Clause": 1_700,
  Zlib: 1_000,
  "Unicode-3.0": 1_900,
  "Unicode-DFS-2016": 3_100,
  "MPL-2.0": 17_000,
  "0BSD": 700,
  "MIT-0": 1_000,
  "BSL-1.0": 1_400,
  "CC0-1.0": 7_200,
  Unlicense: 1_300,
  "CDLA-Permissive-2.0": 3_200,
};
const EXTRA_LENGTH = 2_000;

/**
 * The licences of a licence text: the IDs of its `SPDX-License-Identifier:`
 * lines, and the IDs of the marks of the texts that the script knows. Empty
 * when the script does not know the text.
 */
export function classifyText(text) {
  const ids = [];
  for (const match of text.matchAll(/SPDX-License-Identifier:\s*(.+)$/gim)) {
    const expression = normalizeExpression(match[1].replace(/\s*(\*\/|-->|#).*$/, ""));
    ids.push(...licenceIds(expression));
  }
  // An SPDX document (LICENSE.spdx) names the licence of its package. Its
  // DataLicense is the licence of the document itself, not of the code.
  for (const match of text.matchAll(/^PackageLicense(Declared|Concluded):\s*(.+)$/gm)) {
    ids.push(...licenceIds(normalizeExpression(match[2])));
  }
  // A text that is only an SPDX expression, for example "MIT OR Apache-2.0".
  const bare = text.trim();
  if (/^[A-Za-z0-9.+-]+( (AND|OR|WITH) [A-Za-z0-9.+-]+)*$/.test(bare) && bare.length < 200) {
    if (/[0-9]|\b(MIT|ISC|Zlib|Unlicense)\b/.test(bare)) ids.push(...licenceIds(bare));
  }
  let flat = text
    .replace(/^[ \t]*(\/\/+|#+|\*+|\/\*+|;+)[ \t]?/gm, "")
    .toLowerCase()
    .replace(/\s+/g, " ");
  // Known texts that name a GNU licence only to describe their own terms.
  for (const mention of KNOWN_MENTIONS) flat = flat.replace(mention, " ");
  const marked = KNOWN_TEXTS.filter(([, mark]) => mark.test(flat)).map(([id]) => id);
  if (
    !marked.includes("BSD-3-Clause") &&
    /redistribution and use in source and binary forms/.test(flat)
  ) {
    marked.push("BSD-2-Clause");
  }
  // The Unicode licences hold the MIT sentence of the grant.
  if (marked.includes("Unicode-3.0") || marked.includes("Unicode-DFS-2016")) {
    const index = marked.indexOf("MIT");
    if (index >= 0) marked.splice(index, 1);
  }
  // The texts with no condition of notice: 0BSD (the ISC text without it) and
  // MIT-0 (the MIT text without it).
  const swap = (from, to, condition) => {
    const index = marked.indexOf(from);
    if (index >= 0 && !condition.test(flat)) marked[index] = to;
  };
  swap("ISC", "0BSD", /provided that the above copyright notice and this permission notice appear/);
  swap("MIT", "MIT-0", /the above copyright notice and this permission notice shall be included/);
  return [...new Set([...ids, ...marked])];
}

/**
 * True when the text is longer than the known texts of its licences
 * (`ids`, from `classifyText`): it can hold one more licence. A licence with
 * no known length does not count.
 */
export function longerThanKnown(text, ids) {
  const lengths = ids.map((id) => KNOWN_LENGTH[id]);
  if (lengths.length === 0 || lengths.includes(undefined)) return false;
  const flat = text.replace(/\s+/g, " ");
  return flat.length > lengths.reduce((sum, each) => sum + each, EXTRA_LENGTH);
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
 * workspace are the app itself and are not in the list. `own` (the package
 * IDs of each workspace of the repository) adds the crates of the other
 * workspace: the phone app uses the shared crate of the desktop workspace.
 */
export function cratesOf(treeOutput, metadata, own = []) {
  const members = new Set([...metadata.workspace_members, ...own]);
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
 * and can have a `version` and `targets` (the Rust targets whose program holds
 * the code, such as the Kotlin of the .apk: #647; with no `targets`, each
 * target).
 */
export function vendoredOf(projectRoot, entries) {
  return entries
    .map((entry) => {
      for (const key of ["name", "license", "source", "origin", "notice", "use"]) {
        if (typeof entry[key] !== "string" || entry[key] === "") {
          throw new NoticesError(`an entry of vendored.json has no ${key}`);
        }
      }
      if (
        entry.targets !== undefined &&
        !(
          Array.isArray(entry.targets) &&
          entry.targets.length > 0 &&
          entry.targets.every((target) => typeof target === "string" && target !== "")
        )
      ) {
        throw new NoticesError(
          `the entry ${entry.name} of vendored.json has targets that are not a list of Rust targets`,
        );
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
        targets: entry.targets,
      };
    })
    .sort(comparePackages);
}

/** The shared entries for the program of `target`: a vendored entry only for its targets. */
export function sharedFor(shared, target) {
  return shared.filter(
    (entry) =>
      entry.kind !== "vendored" || entry.targets === undefined || entry.targets.includes(target),
  );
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
 * The entry of scripts/notices/accept.json for the text `path` of `pkg`, or
 * undefined. An entry names the kind, the name, the version and the path, and
 * the licence that a review found in the text.
 */
function acceptedText(pkg, path, accept) {
  return accept.find(
    (entry) =>
      entry.kind === pkg.kind &&
      entry.name === pkg.name &&
      entry.version === pkg.version &&
      entry.path === path,
  );
}

/**
 * The entries of `allowedFor` for the package (kind and name) and the
 * expression: a licence that the owner allowed for one package by name.
 * Another package with the same licence is still not on the list.
 */
function byName(allow, pkg, expression) {
  return (allow.allowedFor ?? []).filter(
    (each) => each.kind === pkg.kind && each.name === pkg.name && each.expression === expression,
  );
}

/**
 * True when an entry of `allowedFor` allows the licence for the package in
 * the program of `target`. An entry with `targets` allows it only in the
 * program of those Rust targets.
 */
export function allowedByName(allow, pkg, expression, target) {
  return byName(allow, pkg, expression).some(
    (each) => each.targets === undefined || (target !== undefined && each.targets.includes(target)),
  );
}

/** The words of a problem for a licence that an entry allows by name only for other targets. */
function otherTargetsText(allow, pkg, expression, target) {
  const targets = byName(allow, pkg, expression).flatMap((each) => each.targets ?? []);
  return targets.length === 0
    ? ""
    : ` (allowedFor allows it by name only for ${targets.join(", ")}, not for ${target ?? "this build"})`;
}

/**
 * The line of the phone file with the SHA-256 of its inputs (#611): the lock
 * files, package.json, the manifest of the phone crate, rust-toolchain.toml
 * (the version of the Rust standard library), the data of scripts/notices/
 * and the two scripts. The
 * package check (scripts/check-phone-notices.mjs) compares it with the
 * inputs of the tree, so an old file of the same target fails.
 */
export const INPUTS_LINE = "Inputs: sha256:";

/** The inputs of the phone file, relative to `base`, with `/`, sorted. */
export function phoneInputFiles(base = root) {
  const files = ["mobile/src-tauri/Cargo.lock", "mobile/src-tauri/Cargo.toml", "package.json"];
  files.push("pnpm-lock.yaml", "rust-toolchain.toml");
  files.push("scripts/android-libraries.mjs", "scripts/third-party-notices.mjs");
  const walk = (folder) => {
    for (const name of readdirSync(join(base, folder), { withFileTypes: true })) {
      const path = `${folder}/${name.name}`;
      if (name.isDirectory()) walk(path);
      else if (name.isFile()) files.push(path);
    }
  };
  walk("scripts/notices");
  return files.sort();
}

/** The SHA-256 of the inputs of the phone file (each path, its size and its bytes). */
export function inputsHash(base = root) {
  const hash = createHash("sha256");
  for (const file of phoneInputFiles(base)) {
    const bytes = readFileSync(join(base, file));
    hash.update(`${file}\0${bytes.length}\0`);
    hash.update(bytes);
  }
  return hash.digest("hex");
}

/** True for an Android target: its program holds the Android libraries (#611). */
export function isAndroidTarget(target) {
  return /-linux-android(eabi)?$/.test(target);
}

/**
 * The entries of the Android libraries of the reviewed file
 * scripts/notices/android-libraries.json for the program of `target`
 * (#611). Each licence must be on the allow list, or be allowed by name
 * (kind `maven`, name `group:name`). The texts: the standard texts
 * (`standardTexts` of the entry, by default each licence of the expression;
 * from scripts/notices/texts/ or `licenceTexts` of the file), then each file
 * of `files` (a path under scripts/notices/: the NOTICE and licence files of
 * the jar or aar). `readFile` reads such a path.
 */
export function androidEntries(
  reviewed,
  allow,
  standardTexts,
  target,
  readFile = (path) => readFileSync(join(DATA, path), "utf8"),
) {
  const allowed = new Set(allow.allowed);
  const waitFor = new Set((allow.waitForOwner ?? []).map((entry) => entry.expression));
  const texts = { ...standardTexts, ...(reviewed.licenceTexts ?? {}) };
  const problems = [];
  const waiting = [];
  const used = new Set();
  const entries = reviewed.libraries.map((library) => {
    const pkg = { kind: "maven", name: `${library.group}:${library.name}` };
    const label = `Android library ${pkg.name} ${library.version}`;
    const expression = normalizeExpression(library.licence);
    if (expression === "") {
      problems.push(`${label} has no licence`);
    } else if (allowedByName(allow, pkg, expression, target)) {
      used.add(`${pkg.kind} ${pkg.name}: ${expression}`);
    } else if (waitFor.has(expression)) {
      used.add(expression);
      waiting.push(`${label}: ${expression}`);
    } else if (allowed.has(expression)) {
      used.add(expression);
    } else {
      problems.push(
        `${label} has the licence "${expression}", which is not on the allow list scripts/notices/allow.json${otherTargetsText(allow, pkg, expression, target)}`,
      );
    }
    const entryTexts = [];
    for (const id of library.standardTexts ?? licenceIds(expression)) {
      if (texts[id] === undefined) {
        problems.push(
          `${label}: no text of ${id} in scripts/notices/texts/ or in licenceTexts of scripts/notices/android-libraries.json`,
        );
      } else {
        entryTexts.push(cleanText(texts[id]));
      }
    }
    for (const path of library.files ?? []) {
      let text;
      try {
        text = cleanText(readFile(path));
      } catch (error) {
        problems.push(`${label}: cannot read scripts/notices/${path}: ${error.message}`);
        continue;
      }
      if (!entryTexts.includes(text)) entryTexts.push(text);
    }
    if (entryTexts.length === 0) problems.push(`${label} has no licence text`);
    return {
      kind: "maven",
      name: pkg.name,
      version: library.version,
      expression,
      texts: entryTexts,
      note: library.note,
    };
  });
  return { entries, problems, waiting, used };
}

/**
 * Finds the licence texts of each package and checks each one against the
 * allow list. The options: `target` (the Rust target of the program, for an
 * entry of `allowedFor` with `targets`), `skip` (the rules of scripts/notices/skip.json),
 * `accept` (the entries of scripts/notices/accept.json), `cache` (a Map that
 * keeps the files of each folder between two calls) and `limits`. Returns
 * `{ entries, problems, waiting, used, notes, usedRules, usedAccepts }`:
 * `problems` is empty when each package passes, `waiting` names each package
 * whose licence waits for a decision of the owner, `used` holds each licence
 * that a package has, `notes` holds the lines to print, and `usedRules` and
 * `usedAccepts` hold each rule of skip.json and each entry of accept.json
 * that names a package.
 *
 * A text in a subfolder with no licence that the script knows, or that is
 * longer than the known texts of its licences, is a problem, unless an entry
 * of accept.json names it. The licence of that entry then counts too.
 */
export function checkPackages(packages, allow, standardTexts, options = {}) {
  const { skip = [], accept = [], cache = new Map(), limits = LIMITS, target } = options;
  const allowed = new Set(allow.allowed);
  const waitFor = new Set((allow.waitForOwner ?? []).map((entry) => entry.expression));
  const allowedFor = (pkg, expression) => allowedByName(allow, pkg, expression, target);
  const otherTargets = (pkg, expression) => otherTargetsText(allow, pkg, expression, target);
  const problems = [];
  const waiting = [];
  const used = new Set();
  const notes = [];
  const usedRules = new Set();
  const usedAccepts = new Set();
  const entries = packages.map((pkg) => {
    const label = `${pkg.kind} ${pkg.name} ${pkg.version}`;
    const expression = normalizeExpression(pkg.license);
    const entry = { ...pkg, expression, texts: [], nestedFiles: [], authorsNote: undefined };
    if (expression === "") {
      problems.push(`${label} has no licence expression`);
      return entry;
    }
    used.add(expression);
    if (allowedFor(pkg, expression)) {
      used.add(`${pkg.kind} ${pkg.name}: ${expression}`);
    } else if (waitFor.has(expression)) {
      waiting.push(`${label}: ${expression}`);
    } else if (!allowed.has(expression)) {
      problems.push(
        `${label} has the licence "${expression}", which is not on the allow list scripts/notices/allow.json${otherTargets(pkg, expression)}`,
      );
    }
    let files = pkg.files;
    if (files === undefined) {
      const folders = skippedFolders(pkg, skip, usedRules, notes);
      const key = [pkg.folder, pkg.extraFile ?? "", ...folders].join("\0");
      if (!cache.has(key)) {
        try {
          cache.set(key, licenceFiles(pkg.folder, pkg.extraFile, folders, limits));
        } catch (error) {
          if (error instanceof NoticesError) throw new NoticesError(`${label}: ${error.message}`);
          throw error;
        }
      }
      files = cache.get(key);
    }
    const named = new Set(licenceIds(expression));
    // A family ID (GPL) counts as named by a licence of the family (GPL-3.0-only).
    const isNamed = (id) => named.has(id) || [...named].some((each) => each.startsWith(`${id}-`));
    // The texts of the repository (the notices of copied code, the standard
    // texts) have their review in the repository; the texts of a package are
    // checked here.
    const checked = pkg.files === undefined ? files : [];
    // `standardTexts` of a reviewed entry: the standard texts that the file
    // refers to, but that the package does not hold.
    const extraTexts = [];
    for (const file of checked) {
      if (file.nested) entry.nestedFiles.push({ path: file.name, text: file.text });
      const accepted = acceptedText(pkg, file.name, accept);
      // `mentions`: the licences that the text names, but that do not apply to
      // the code of the package (for example the licence of a C library that
      // the bindings call).
      const mentions = accepted?.mentions ?? [];
      const found = classifyText(file.text).filter((id) => !mentions.includes(id));
      let ids = [...found];
      if (accepted !== undefined) {
        usedAccepts.add(accepted);
        extraTexts.push(...(accepted.standardTexts ?? []));
        const reviewed = licenceIds(normalizeExpression(accepted.licence));
        // The entry must name each licence that the script finds in the text.
        // A family ID (for example APSL) counts as named by a licence of the
        // family (APSL-2.0).
        const hidden = found.filter(
          (id) => !reviewed.some((each) => each === id || each.startsWith(`${id}-`)),
        );
        if (hidden.length > 0) {
          problems.push(
            `${label}: the text ${file.name} has the licence ${hidden.join(", ")}, which its entry of scripts/notices/accept.json does not name`,
          );
        }
        if (accepted.notInProgram === true) {
          // The text covers no code of the program: its licence is not checked
          // against the allow list, but each run names it.
          notes.push(
            `${label}: the text ${file.name} has the licence ${accepted.licence}, which covers no code of the program (scripts/notices/accept.json): ${accepted.reason}`,
          );
          continue;
        }
        ids = reviewed;
      } else if (found.length === 0) {
        problems.push(
          `${label}: the script does not know the licence of the text ${file.name}. Review the text, and add an entry to scripts/notices/accept.json`,
        );
      } else if (longerThanKnown(file.text, found)) {
        problems.push(
          `${label}: the text ${file.name} is longer than the known texts of ${found.join(", ")}, so it can hold one more licence. Review the text, and add an entry to scripts/notices/accept.json`,
        );
      }
      for (const id of new Set(ids)) {
        if (isNamed(id)) continue;
        if (!file.nested && accepted === undefined) {
          // A file of the package itself must fit the licence of its package
          // data, unless a reviewed entry names the other licence. That
          // licence must then be on the allow list by itself, as in a
          // subfolder.
          problems.push(
            `${label}: the text ${file.name} has the licence ${id}, which the package data ("${expression}") does not name. Review the text, and add an entry to scripts/notices/accept.json`,
          );
          continue;
        }
        used.add(id);
        if (allowedFor(pkg, id)) {
          used.add(`${pkg.kind} ${pkg.name}: ${id}`);
        } else if (waitFor.has(id)) {
          waiting.push(`${label}: ${id} in ${file.name}`);
        } else if (!allowed.has(id)) {
          problems.push(
            `${label} has the licence ${id} in ${file.name}; its package data does not name it, and the allow list scripts/notices/allow.json does not have it by itself${otherTargets(pkg, id)}`,
          );
        }
      }
    }
    const own = files.filter((each) => !each.nested);
    if (own.length > 0) {
      entry.texts = own.map((file) => file.text);
      for (const id of new Set(extraTexts)) {
        if (standardTexts[id] === undefined) {
          problems.push(
            `${label}: its entry of scripts/notices/accept.json names the standard text ${id}, which scripts/notices/texts/ does not have`,
          );
        } else if (!entry.texts.includes(standardTexts[id])) {
          entry.texts.push(standardTexts[id]);
        }
      }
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
  return { entries, problems, waiting, used, notes, usedRules, usedAccepts };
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
  // Only in the file of an Android target (#611).
  { kind: "maven", title: "Android libraries in the program", what: "library", optional: true },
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
export function renderNotices({ product, version, target, entries, inputs }) {
  const ids = new Map();
  const users = [];
  const sections = SECTIONS.map((section) => ({
    ...section,
    entries: entries.filter((entry) => entry.kind === section.kind),
  })).filter((section) => !section.optional || section.entries.length > 0);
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
    // Wrapped here: the product name of the phone app is longer.
    wrap(
      "",
      `${product} contains code of the projects below. Each project keeps its own licence. The first part gives the name, the version and the licence of each project. The second part gives the licence texts and the notices of the projects. A project with no licence file in its package names its authors, and has the standard text of its licence. A licence file in a subfolder of a package is under its path in the package.`.split(
        " ",
      ),
      "",
    ).trimStart(),
    "",
  ];
  if (inputs !== undefined) out.push(`${INPUTS_LINE}${inputs}`, "");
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
 * The builds that the run for the file of `target` checks, as
 * `{ app, target }`, the target of the file first. A desktop target also
 * checks the other desktop release targets. A phone target checks only
 * itself (#611): a licence of one app never stops the build of the other.
 */
export function targetsToCheck(target) {
  if (isPhoneTarget(target)) return [{ app: "phone", target }];
  return [
    { app: "desktop", target },
    ...RELEASE_TARGETS.filter((other) => other !== target).map((other) => ({
      app: "desktop",
      target: other,
    })),
  ];
}

/** The builds of `--check <desktop|phone|all>`: each release target of the app, or of both. */
export function checkTargets(which) {
  const apps = which === "all" ? Object.values(APPS) : [APPS[which]];
  if (apps.some((app) => app === undefined)) {
    throw new NoticesError(`--check takes desktop, phone or all, not "${which}"`);
  }
  return apps.flatMap((app) => app.targets.map((target) => ({ app: app.name, target })));
}

/** The apps whose release targets are each in `builds`. */
export function coveredApps(builds) {
  return Object.values(APPS)
    .filter((app) =>
      app.targets.every((target) =>
        builds.some((each) => each.app === app.name && each.target === target),
      ),
    )
    .map((app) => app.name);
}

/** The packages of the text of a Cargo.lock: a Set of `name` and of `name@version`. */
export function lockPackages(text) {
  const found = new Set();
  for (const block of text.split(/^\[\[package\]\]$/m).slice(1)) {
    const name = /^name = "([^"]+)"$/m.exec(block)?.[1];
    const version = /^version = "([^"]+)"$/m.exec(block)?.[1];
    if (name !== undefined) {
      found.add(name);
      if (version !== undefined) found.add(`${name}@${version}`);
    }
  }
  return found;
}

/**
 * The apps that an entry of the data files is for: an npm package and a
 * licence expression are for both, a crate for each app whose lock file has
 * it (`locks`: app name -> `lockPackages`). `key` is `name@version`, or the
 * name for an entry of each version.
 */
export function entryApps(kind, key, locks) {
  // The Android libraries are only in the phone app (#611).
  if (kind === "maven") return ["phone"];
  if (kind !== "crate") return Object.keys(APPS);
  return Object.keys(APPS).filter((app) => locks[app]?.has(key));
}

/**
 * True when the run warns about an unused entry for `apps`: the run checked
 * each release target of each such app. An entry for no app (a crate of no
 * lock file) gets the warning from each run that checked one whole app.
 */
export function warnsFor(apps, covered) {
  return apps.length === 0 ? covered.length > 0 : apps.every((app) => covered.includes(app));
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
 * The lines of the warnings: the run goes on, but a person must look. In a run
 * of GitHub Actions (`GITHUB_ACTIONS=true`), each one also comes as a
 * `::warning::` line, so that the summary of the run shows it.
 */
export function warningLines(texts, env) {
  const lines = [];
  for (const text of texts) {
    lines.push(`third-party-notices: ${text}`);
    if (env.GITHUB_ACTIONS === "true") lines.push(`::warning title=Third-party notices::${text}`);
  }
  return lines;
}

/** The warning lines for each package that waits for the owner. */
export function ownerLines(waiting, env) {
  return warningLines(
    [...waiting].map(
      (line) => `WAITS FOR THE OWNER (scripts/notices/allow.json, waitForOwner): ${line}`,
    ),
    env,
  );
}

/**
 * The packages and the code that each target shares: the Rust standard
 * library, the npm packages of the user interface and the copied code of
 * vendored.json.
 */
export function sharedEntries({ projectRoot, release, standardTexts, vendored }) {
  return [
    rustStdEntry(release, standardTexts),
    ...npmPackagesOf(projectRoot),
    ...vendoredOf(projectRoot, vendored),
  ];
}

/** An error text when the notices file is over the bound of its size, else undefined. */
export function sizeProblem(text, limit = LIMITS.outputBytes) {
  const size = Buffer.byteLength(text, "utf8");
  return size > limit
    ? `the notices file has ${size} bytes, over the bound of ${limit} (LIMITS.outputBytes)`
    : undefined;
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
      options: { target: { type: "string" }, out: { type: "string" }, check: { type: "string" } },
      strict: true,
    });
    if (values.check !== undefined && (values.target !== undefined || values.out !== undefined)) {
      throw new NoticesError("--check writes no file: give no --target and no --out with it");
    }
    const rustc = rustcInfo(run("rustc", ["-vV"]));
    const target = values.target ?? rustc.host;
    const targets =
      values.check === undefined ? targetsToCheck(target) : checkTargets(values.check);
    const written = values.check === undefined ? APPS[targets[0].app] : undefined;
    // The metadata of each app that the run checks: the phone crate has its
    // own lock file.
    const apps = {};
    for (const each of Object.values(APPS).filter((app) =>
      targets.some((build) => build.app === app.name),
    )) {
      const metadata = JSON.parse(
        run(
          "cargo",
          ["metadata", "--format-version", "1", "--locked", "--manifest-path", each.manifest],
          FETCH_HINT,
        ),
      );
      const pkg = metadata.packages.find((p) => p.id === metadata.resolve?.root);
      if (pkg === undefined) {
        throw new NoticesError(`cargo metadata of ${each.manifest} names no root package`);
      }
      apps[each.name] = { ...each, metadata, pkg };
    }
    // The crates of the repository itself (the members of each workspace and
    // the path crates in the repository, such as the shared crate of the
    // phone app) are not listed.
    const own = Object.values(apps).flatMap((each) =>
      each.metadata.packages
        .filter((p) => p.source == null && !relative(root, p.manifest_path).startsWith(".."))
        .map((p) => p.id),
    );
    // The lock files say which app an entry of the data files is for.
    const locks = Object.fromEntries(
      Object.values(APPS).map((app) => [
        app.name,
        lockPackages(readFileSync(join(root, dirname(app.manifest), "Cargo.lock"), "utf8")),
      ]),
    );
    const covered = coveredApps(targets);
    const allow = JSON.parse(readFileSync(join(DATA, "allow.json"), "utf8"));
    const vendored = JSON.parse(readFileSync(join(DATA, "vendored.json"), "utf8"));
    const skip = JSON.parse(readFileSync(join(DATA, "skip.json"), "utf8")).folders;
    const accept = JSON.parse(readFileSync(join(DATA, "accept.json"), "utf8")).texts;
    const standardTexts = readStandardTexts();
    const shared = sharedEntries({
      projectRoot: root,
      release: rustc.release,
      standardTexts,
      vendored: vendored.files,
    });

    // Each problem with the targets that have it: a crate of one system names
    // its system.
    const problems = new Map();
    const waiting = new Set();
    const used = new Set();
    const notes = new Set();
    const usedRules = new Set();
    const usedAccepts = new Set();
    const cache = new Map();
    let result0;
    for (const [index, each] of targets.entries()) {
      const app = apps[each.app];
      const tree = run(
        "cargo",
        cargoTreeArgs(app.manifest, `${app.pkg.name}@${app.pkg.version}`, each.target),
        FETCH_HINT,
      );
      const crates = cratesOf(tree, app.metadata, own);
      const result = checkPackages(
        [...crates, ...sharedFor(shared, each.target)],
        allow,
        standardTexts,
        {
          skip,
          accept,
          cache,
          target: each.target,
        },
      );
      // The Java and Kotlin libraries of the .apk (#611).
      if (isAndroidTarget(each.target)) {
        const android = androidEntries(readLibraries(), allow, standardTexts, each.target);
        result.entries.push(...android.entries);
        result.problems.push(...android.problems);
        result.waiting.push(...android.waiting);
        for (const key of android.used) result.used.add(key);
      }
      for (const problem of result.problems) {
        problems.set(problem, [...(problems.get(problem) ?? []), each.target]);
      }
      for (const line of result.waiting) waiting.add(line);
      for (const expression of result.used) used.add(expression);
      for (const line of result.notes) notes.add(line);
      for (const rule of result.usedRules) usedRules.add(rule);
      for (const entry of result.usedAccepts) usedAccepts.add(entry);
      if (index === 0) result0 = result;
    }
    const warnings = [...notes];
    const listed = [...allow.allowed, ...(allow.waitForOwner ?? []).map((e) => e.expression)];
    const warns = (kind, key) => warnsFor(entryApps(kind, key, locks), covered);
    for (const expression of listed.filter((e) => !used.has(e) && warns("licence", e))) {
      warnings.push(`no package has the listed licence "${expression}": remove it from allow.json`);
    }
    for (const each of allow.allowedFor ?? []) {
      if (
        !used.has(`${each.kind} ${each.name}: ${each.expression}`) &&
        warns(each.kind, each.name)
      ) {
        warnings.push(
          `no ${each.kind} ${each.name} has the licence "${each.expression}": remove its allowedFor entry from allow.json`,
        );
      }
    }
    for (const rule of skip.filter(
      (r) => !usedRules.has(r) && warns(r.kind, `${r.name}@${r.version}`),
    )) {
      warnings.push(
        `no package is ${rule.kind} ${rule.name} ${rule.version}: remove its rule from skip.json`,
      );
    }
    for (const entry of accept.filter(
      (e) => !usedAccepts.has(e) && warns(e.kind, `${e.name}@${e.version}`),
    )) {
      warnings.push(
        `no package has the text ${entry.path} of ${entry.kind} ${entry.name} ${entry.version}: remove its entry from accept.json`,
      );
    }
    for (const line of [...ownerLines(waiting, env), ...warningLines(warnings, env)]) {
      console.log(line);
    }
    if (problems.size > 0) {
      for (const [problem, where] of problems) log(`FAIL: ${problem} (${where.join(", ")})`);
      return 1;
    }
    const checked = targets.map((each) => `${each.target} (${each.app})`).join(", ");
    if (written === undefined) {
      log(`checked ${checked}; wrote no file (--check)`);
      return 0;
    }
    const tauri = JSON.parse(readFileSync(join(root, written.config), "utf8"));
    const out = resolve(root, values.out ?? written.out);

    const text = renderNotices({
      product: `${tauri.productName}${written.suffix}`,
      version: apps[written.name].pkg.version,
      target,
      entries: result0.entries,
      inputs: written.name === "phone" ? inputsHash() : undefined,
    });
    const tooLarge = sizeProblem(text);
    if (tooLarge !== undefined) throw new NoticesError(tooLarge);
    // The file must not name a folder of this machine.
    const path = pathInText(text, [root, homedir()]);
    if (path !== undefined) throw new NoticesError(`the text names the path ${path}`);
    mkdirSync(dirname(out), { recursive: true });
    writeFileSync(out, text);
    const counts = SECTIONS.map(
      (s) => `${result0.entries.filter((e) => e.kind === s.kind).length} ${s.what}`,
    );
    log(
      `wrote ${NOTICES_FILE} of the ${written.name} app for ${target}: ${counts.join(", ")}; checked ${checked}`,
    );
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
