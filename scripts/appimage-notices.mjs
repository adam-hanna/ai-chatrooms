// The notices of the files of other projects in the AppImage (#607).
//
// The AppImage holds files of the build machine (Ubuntu 22.04): linuxdeploy
// copies each library that the program needs and that is not on the exclude
// list of AppImage (WebKitGTK, GTK, GLib and others), and its GTK plugin
// copies data folders (GSettings schemas, the gdk-pixbuf loaders; release-
// linux.mjs removes the GObject typelibs and the files that gdk-pixbuf cannot
// load before this step). The tools of the AppImage add their own files
// (AppRun, a hook, the runtime). These are not crates and not npm packages, so
// scripts/third-party-notices.mjs does not list them. The Debian package, the
// macOS app and the Windows installer hold no such files.
//
// scripts/release-linux.mjs calls `writeAppImageNotices` on the AppDir before
// it packs the AppImage again. The function:
//
// 1. Sorts each file of the AppDir: a file of the app (APP_FILES), a file of a tool
//    (scripts/notices/system.json, `tools`), a file that the build makes (a
//    cache, `buildFiles`), a copyright file (usr/share/doc/<package>/
//    copyright), or a file of a system package.
// 2. Finds the Ubuntu package of each file of a system package (`dpkg -S`,
//    with links of -dev packages followed to their targets), and the version
//    and the source package of each package (`dpkg-query`). The package must
//    hold the file at the place that `machinePaths` gives; a file that no
//    package holds there fails the run.
// 3. Checks each package against the reviewed list: each package name needs
//    an entry with a class (permissive, lgpl, library-not-gpl, gpl-library,
//    needs-owner) and a reason. A package with no entry fails the run: a
//    person must read its copyright file. A gpl-library or needs-owner entry
//    fails the run until the owner accepts it (`ownerAccepted: true`). The
//    class and the decision belong to the copyright file that a person read:
//    a copyright file with another SHA-256 fails the run until a person reads
//    it again. A new version with the same copyright file is a warning.
// 4. Checks that the copyright file of each package is in the AppImage
//    (linuxdeploy copies most of them), and copies a missing one from the
//    build machine. A package with no copyright file fails the run.
// 5. Finds each licence text that a copyright file names in
//    /usr/share/common-licenses, and puts it at the same path in the
//    AppImage, from the texts of base-files in scripts/notices/system-texts/
//    common-licenses (pinned by SHA-256 in system.json). A name with no such
//    text fails the run, and so does a copyright file that names a copyleft
//    licence with no such path and no full licence text (#619).
// 6. Checks the files of the tools against their pinned SHA-256.
// 7. Prints the full state, and collects each failure: the run reports all of
//    them, then fails. With no failure, it adds a section to
//    THIRD-PARTY-NOTICES.txt of the AppDir: one entry for each package (its
//    class, its files, the URL of the source of the exact version and the
//    path of its copyright file in the AppImage), the files that the build
//    makes, the tools with their licence texts, and the licence texts of
//    usr/share/common-licenses. The section also names the source archive
//    that the release holds next to the AppImage, and the folder of each
//    package of SOURCE_CLASSES and of the runtime in it (#619;
//    scripts/appimage-sources.mjs makes the archive). The copyright files stay in usr/share/doc of
//    the AppImage; the section does not copy them. The Debian package keeps
//    the notices file with no such section.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  statSync,
  symlinkSync,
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

/** The title of the section of the system packages. */
export const SYSTEM_TITLE = "System packages in the AppImage";

/** The libraries that the notices of each AppImage must name (the smoke test checks them). */
export const REQUIRED_LIBRARIES = [
  { name: "WebKitGTK", pattern: /^libwebkit2gtk-4\.1\.so/ },
  { name: "GTK", pattern: /^libgtk-3\.so/ },
  { name: "GLib", pattern: /^libglib-2\.0\.so/ },
];

/** The classes of an entry of scripts/notices/system.json. */
export const CLASSES = {
  permissive: "permissive licences (MIT, BSD, X11 and the like)",
  lgpl: "the library code is under the LGPL",
  "library-not-gpl":
    "the library is under the LGPL or permissive licences; the GPL covers only packaging, tools, tests, examples, docs, kernel headers with the syscall note, or a header of which the shipped library holds no code",
  "gpl-library": "GPL code is compiled into the library",
  "needs-owner": "a person could not place the licence",
};

/** The classes that need the word of the owner (`ownerAccepted: true`). */
export const OWNER_CLASSES = ["gpl-library", "needs-owner"];

/**
 * The classes whose source packages the release holds in the source archive
 * next to the AppImage (#619; scripts/appimage-sources.mjs).
 */
export const SOURCE_CLASSES = ["gpl-library", "lgpl"];

/** The file name of the source archive of the AppImage of a version (#619). */
export function sourceArchiveName(productName, version) {
  return `${productName.replaceAll(" ", "-")}_${version}_AppImage-sources.tar`;
}

/** The top folder in the source archive: its file name with no `.tar`. */
export function sourceArchiveTop(name) {
  return name.replace(/\.tar$/, "");
}

/** A version as the file names of a Debian source package have it: with no epoch. */
export function fileVersion(version) {
  return version.replace(/^\d+:/, "");
}

/** The folder of an Ubuntu source package in the source archive (below the top folder). */
export function sourceFolder(source, version) {
  return `ubuntu/${source}_${fileVersion(version)}`;
}

/** The folder of the sources of the AppImage runtime in the source archive. */
export const RUNTIME_SOURCE_FOLDER = "runtime";

const root = fileURLToPath(new URL("..", import.meta.url));
const DATA = join(root, "scripts", "notices", "system.json");
const TEXTS = join(root, "scripts", "notices", "system-texts");
const COMMON = join(TEXTS, "common-licenses");
const COMMON_DIR = "usr/share/common-licenses";
// The multiarch folder of the build machine (x64).
const MULTIARCH = "x86_64-linux-gnu";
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
 * The licences of a copyright file, for the report only (not a check). A file
 * in the format DEP-5 gives `{ format: "dep5", licences, files }`: `licences`
 * holds the first line of the `License:` field of the header and of each
 * `Files:` paragraph, sorted, and `files` maps each licence to the file
 * patterns of its paragraphs. A file in free text gives `{ format: "free",
 * licences: [], files: {} }`.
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

/**
 * The exact paths of the files of the app in the AppDir: the program, the
 * notices file (the only resource of the app), the desktop file and the icon
 * at the top and in usr/share, and the icons of `bundle.icon` of
 * tauri.conf.json (32x32, 128x128, 128x128@2x). Each other file must be a
 * file of a tool, of the build or of a package.
 */
export function appFiles(exec, productName) {
  return [
    ".DirIcon",
    `${productName}.desktop`,
    `${productName}.png`,
    `usr/bin/${exec}`,
    `usr/lib/${productName}/${NOTICES_FILE}`,
    `usr/share/applications/${productName}.desktop`,
    ...APP_ICON_SIZES.map((size) => `usr/share/icons/hicolor/${size}/apps/${exec}.png`),
  ];
}

/** The folders of the icons of the app in usr/share/icons/hicolor. */
export const APP_ICON_SIZES = ["32x32", "128x128", "256x256@2"];

/**
 * The places on the build machine where a package holds a file of the AppDir
 * (a path in the AppDir). linuxdeploy puts each library of
 * /usr/lib/x86_64-linux-gnu, /lib/x86_64-linux-gnu, /usr/lib or /lib in
 * usr/lib, and the GTK plugin copies folders below them in the same way
 * (usr/lib/gio/modules is /usr/lib/x86_64-linux-gnu/gio/modules). Tauri
 * keeps the folder of the WebKitGTK helpers (usr/lib/x86_64-linux-gnu/...),
 * and usr/share keeps its path. Any other path has no place.
 */
export function machinePaths(file) {
  if (file.startsWith(`usr/lib/${MULTIARCH}/`)) {
    const rest = file.slice(`usr/lib/${MULTIARCH}/`.length);
    return [`/usr/lib/${MULTIARCH}/${rest}`, `/lib/${MULTIARCH}/${rest}`];
  }
  if (file.startsWith("usr/lib/")) {
    const rest = file.slice("usr/lib/".length);
    return [
      `/usr/lib/${MULTIARCH}/${rest}`,
      `/lib/${MULTIARCH}/${rest}`,
      `/usr/lib/${rest}`,
      `/lib/${rest}`,
    ];
  }
  if (file.startsWith("usr/share/")) return [`/${file}`];
  return [];
}

/**
 * The names of the licence texts that a copyright file points to in
 * /usr/share/common-licenses (for example "GPL-2" or "LGPL-2.1"), sorted.
 */
export function commonLicenceNames(text) {
  const names = new Set();
  for (const match of text.matchAll(
    /\/usr\/share\/common-licenses\/([A-Za-z0-9][A-Za-z0-9._-]*)/g,
  )) {
    names.add(match[1].replace(/\.+$/, ""));
  }
  return [...names].sort(compareText);
}

// The names of copyleft licences in a copyright file.
const COPYLEFT_NAME =
  /\b(?:A?GPL|LGPL|MPL|EPL|CDDL)\b|\bGNU (?:Affero |Lesser |Library )?General Public Licen[cs]e|\bMozilla Public Licen[cs]e|\bEclipse Public Licen[cs]e/gi;
// The parts of a full licence text of the GPL family and of the MPL.
const FULL_TEXT = [
  /TERMS\s+AND\s+CONDITIONS\s+FOR\s+COPYING,\s+DISTRIBUTION\s+AND\s+MODIFICATION/i,
  /^\s*TERMS AND CONDITIONS\s*$/m,
  /incorporates\s+the\s+terms\s+and\s+conditions\s+of\s+version\s+3\s+of\s+the\s+GNU\s+General\s+Public\s+License/i,
  /^\s*1\. Definitions\.?\s*$/m,
];

/**
 * The copyleft licences that a copyright file names when it gives neither a
 * path in /usr/share/common-licenses nor a full licence text (#619): the
 * AppImage would then hold no text of the licence. Empty when the file passes.
 */
export function copyleftWithoutText(text) {
  if (/\/usr\/share\/common-licenses\//.test(text)) return [];
  if (FULL_TEXT.some((pattern) => pattern.test(text))) return [];
  return [...new Set([...text.matchAll(COPYLEFT_NAME)].map((match) => match[0]))].sort(compareText);
}

/**
 * The licence texts that the copyright files name (`names`), against the
 * pinned texts of system.json (`data.licenceTexts`): a name is a text, or an
 * alias of a text (GPL is GPL-3, as in base-files). Returns `{ texts,
 * aliases, failures }`: the names of the texts to ship, the aliases to ship
 * as links, and a failure for each name with no text.
 */
export function licenceTextsFor(names, data) {
  const pinned = data.licenceTexts?.texts ?? {};
  const aliasOf = data.licenceTexts?.aliases ?? {};
  const texts = new Set();
  const aliases = new Map();
  const failures = [];
  for (const name of names) {
    if (pinned[name] !== undefined) {
      texts.add(name);
    } else if (pinned[aliasOf[name]] !== undefined) {
      texts.add(aliasOf[name]);
      aliases.set(name, aliasOf[name]);
    } else {
      failures.push(
        `a copyright file names /usr/share/common-licenses/${name}, and scripts/notices/system-texts/common-licenses has no such text: add the text of base-files and its SHA-256 to licenceTexts of system.json`,
      );
    }
  }
  return { texts: [...texts].sort(compareText), aliases, failures };
}

/** The path of the copyright file of a package in the AppImage. */
export function copyrightPath(name) {
  return `usr/share/doc/${name}/copyright`;
}

/**
 * The kind of a file of the AppDir (a path in the AppDir): "app" (a file of
 * the app itself), "tool" (a file of a tool of the AppImage, in
 * `data.tools`), "build" (a file that the build makes, in
 * `data.buildFiles`), "copyright" (the copyright file of a package), or
 * "package" (a file of a system package).
 */
export function kindOfFile(path, { exec, productName, data }) {
  if (appFiles(exec, productName).includes(path)) return "app";
  if ((data.tools ?? []).some((tool) => tool.path === path)) return "tool";
  if ((data.buildFiles ?? []).some((file) => file.path === path)) return "build";
  if (/^usr\/share\/doc\/[^/]+\/copyright$/.test(path)) return "copyright";
  return "package";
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
 * `dpkg -S` for each base name. Only a package that holds the file at one of
 * its places (`machinePaths`) counts. A file must come from exactly one
 * package. Returns `{ packages: Map<package, paths>, problems }`.
 */
export function packagesOfFiles(files, search) {
  const problems = [];
  const packages = new Map();
  for (const file of files) {
    const places = machinePaths(file);
    const owners = new Set(places.flatMap((place) => search.get(place) ?? []));
    // A package of another architecture (multiarch) does not count.
    const own = [...owners].filter((each) => !/:(i386|armhf|arm64)$/.test(each));
    if (own.length === 0) {
      problems.push(
        `the AppImage file ${file} comes from no package of the build machine (dpkg -S, at ${places.length > 0 ? places.join(" or ") : "no known place"}), and it is not a file of the app, of a tool or of the build`,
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

/**
 * Checks the packages against the reviewed list (scripts/notices/system.json).
 * Each package: `{ package, version, source, sourceVersion, files,
 * copyrightSha256, copyrightInImage, copyrightOnMachine, licences }`.
 * Returns `{ entries, failures, warnings, report, copies }`: the entries of
 * the section, the failures (the run fails when there is one), the warnings,
 * the lines of the full state, and the packages whose copyright file the run
 * copies into the AppImage.
 */
export function checkSystemPackages(packages, data) {
  const failures = [];
  const warnings = [];
  const report = [];
  const copies = [];
  const entries = [];
  const reviewed = new Map((data.packages ?? []).map((entry) => [entry.package, entry]));
  for (const pkg of [...packages].sort((a, b) => compareText(a.package, b.package))) {
    const label = `${pkg.package} ${pkg.version}`;
    const entry = reviewed.get(pkg.package);
    const state = [];
    report.push(`${label} (source ${pkg.source} ${pkg.sourceVersion}): ${pkg.files.length} files`);
    if (pkg.licences !== undefined)
      report.push(`    licences of the copyright file: ${pkg.licences}`);
    if (!pkg.copyrightInImage && !pkg.copyrightOnMachine) {
      failures.push(`${label}: no copyright file in the AppImage and none on the build machine`);
      state.push("NO COPYRIGHT FILE");
    } else if (!pkg.copyrightInImage) {
      copies.push(pkg.package);
      state.push("copyright file added");
    }
    if (entry === undefined) {
      failures.push(
        `${label} is not on the reviewed list scripts/notices/system.json: a person must read its copyright file and add an entry`,
      );
      report.push(`    NOT ON THE LIST ${state.join(", ")}`);
      continue;
    }
    if (CLASSES[entry.class] === undefined) {
      failures.push(`${label}: the entry has the unknown class "${entry.class}"`);
      continue;
    }
    const changed = entry.copyrightSha256 !== pkg.copyrightSha256;
    if (OWNER_CLASSES.includes(entry.class) && entry.ownerAccepted !== true) {
      failures.push(`${label} waits for the owner (class ${entry.class}): ${entry.reason}`);
      state.push("WAITS FOR THE OWNER");
    } else if (changed) {
      state.push("COPYRIGHT FILE CHANGED");
    } else {
      state.push("passes");
    }
    // The class and the decision of the owner belong to the text that a
    // person read.
    if (changed) {
      failures.push(
        `${label}: the copyright file is not the one that a person read (SHA-256 ${pkg.copyrightSha256 ?? "(none)"}, reviewed ${entry.copyrightSha256 ?? "(none)"} of version ${entry.reviewedVersion ?? "(none)"}). Read the new copyright file, set copyrightSha256 and reviewedVersion in scripts/notices/system.json, and change the class and the reason if the licence changed${OWNER_CLASSES.includes(entry.class) ? `; a ${entry.class} entry whose licence text changed needs a new word of the owner` : ""}`,
      );
    } else if (entry.reviewedVersion !== pkg.version) {
      warnings.push(
        `${label}: a new version with the copyright file that a person read (version ${entry.reviewedVersion ?? "(none)"}); set reviewedVersion in scripts/notices/system.json`,
      );
    }
    report.push(`    class ${entry.class}: ${state.join(", ")}`);
    entries.push({
      ...pkg,
      class: entry.class,
      choice: entry.choice,
      note: entry.note,
      decision: entry.decision,
    });
  }
  for (const name of reviewed.keys()) {
    if (!packages.some((pkg) => pkg.package === name)) {
      warnings.push(
        `the entry ${name} of scripts/notices/system.json has no file in this AppImage`,
      );
    }
  }
  return { entries, failures, warnings, report, copies };
}

/**
 * Checks the files of the tools (`data.tools`) in the AppDir: each file with
 * a pinned SHA-256 must have it. `hashOf(path)` gives the SHA-256 of a file of
 * the AppDir, or undefined when it is missing. Returns the failures.
 */
export function checkTools(data, hashOf) {
  const failures = [];
  for (const tool of data.tools ?? []) {
    if (tool.path === undefined) continue;
    const actual = hashOf(tool.path);
    if (actual === undefined) {
      failures.push(`the tool file ${tool.path} is not in the AppDir`);
    } else if (tool.sha256 !== undefined && actual !== tool.sha256) {
      failures.push(
        `the tool file ${tool.path} has the SHA-256 ${actual}, not the pinned ${tool.sha256}`,
      );
    }
  }
  return failures;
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

function list(items) {
  return items.map((each, index, all) => (index < all.length - 1 ? `${each},` : each));
}

/**
 * The section of the AppImage: the system packages, the files that the build
 * makes, the tools with their licence texts (`texts` maps the name of a text
 * file of scripts/notices/system-texts to its text), and the licence texts of
 * usr/share/common-licenses (`licences`, from `licenceTextsFor`; their texts
 * are in `texts` as "common-licenses/<name>"). `app` gives the product, its
 * version, the repository and the issue tracker.
 */
export function renderSystemSection(
  entries,
  data,
  texts,
  system,
  app,
  licences = { texts: [], aliases: new Map() },
) {
  const archive = sourceArchiveName(app.product, app.version);
  const top = sourceArchiveTop(archive);
  const out = [
    "",
    `== ${SYSTEM_TITLE} ==`,
    "",
    wrap(
      "",
      `The AppImage also holds files of ${entries.length} packages of the build system (${system}). Each package keeps its licence. Each entry names the package, the class of its licence after a review, its files in the AppImage, the source package of the exact version and its page on Launchpad, and the path of its copyright file in the AppImage. The copyright file gives the licences. Where it names a licence text in /usr/share/common-licenses, the AppImage holds that text at the same path (usr/share/common-licenses), and the end of this section repeats it. If a link of a source does not work, ask at ${app.issues}. The source of ${app.product} ${app.version} itself is ${app.repository}/tree/v${app.version}. The classes: ${Object.entries(
        CLASSES,
      )
        .map(([name, text]) => `${name}: ${text}`)
        .join("; ")}.`.split(" "),
      "",
    ).trimStart(),
    "",
    wrap(
      "",
      `The source of the GPL and LGPL code: the release of ${app.product} ${app.version} on GitHub (${app.repository}/releases/tag/v${app.version}) holds the file ${archive} next to this AppImage, so the source is at the same place as the AppImage. The file is a tar archive. It holds the source packages of the exact versions of each package of the classes ${SOURCE_CLASSES.join(" and ")} below (the .dsc file and the files that it names; "dpkg-source -x" unpacks one), and the source of the LGPL code of the AppImage runtime (libfuse, and the source of type2-runtime with its libfuse patch and its build scripts). Each entry of these classes names its folder in the archive. The Launchpad page of each entry is a second place to get the source.`.split(
        " ",
      ),
      "",
    ).trimStart(),
  ];
  for (const entry of entries) {
    out.push(
      "",
      `${entry.package} ${entry.version}`,
      wrap(
        "  Class:",
        [
          entry.class,
          ...(entry.choice ? [`(${entry.choice})`] : []),
          ...(entry.decision ? [`(accepted: ${entry.decision})`] : []),
        ]
          .join(" ")
          .split(" "),
        "         ",
      ),
      wrap("  Files:", list(entry.files), "         "),
      `  Source: ${entry.source} ${entry.sourceVersion}, ${sourceUrl(entry.source, entry.sourceVersion)}`,
    );
    if (SOURCE_CLASSES.includes(entry.class)) {
      out.push(
        `  Source in the release: ${top}/${sourceFolder(entry.source, entry.sourceVersion)} in ${archive}`,
      );
    }
    out.push(`  Copyright file in the AppImage: ${copyrightPath(entry.package)}`);
    if (entry.note !== undefined) out.push(wrap("  Note:", entry.note.split(" "), "        "));
  }
  out.push(
    "",
    "== Files that the build of the AppImage makes ==",
    "",
    wrap(
      "",
      "The build makes these files from the files of the packages above. They hold no code of their own.".split(
        " ",
      ),
      "",
    ).trimStart(),
  );
  for (const file of data.buildFiles ?? []) out.push("", file.path, `  Made by: ${file.madeBy}`);
  out.push(
    "",
    "== Tools of the AppImage ==",
    "",
    wrap(
      "",
      "The tools that make the AppImage add these files. Their licence texts follow.".split(" "),
      "",
    ).trimStart(),
  );
  const ids = new Map();
  for (const tool of data.tools ?? []) {
    for (const name of tool.texts) if (!ids.has(name)) ids.set(name, ids.size + 1);
    out.push(
      "",
      tool.name,
      wrap("  File:", (tool.path ?? tool.place).split(" "), "        "),
      wrap("  Project:", tool.project.split(" "), "           "),
      wrap("  Pinned:", tool.pin.split(" "), "          "),
      wrap("  Licence:", tool.licence.split(" "), "           "),
    );
    for (const [index, line] of (tool.source ?? []).entries()) {
      out.push(wrap(index === 0 ? "  Source:" : "         ", line.split(" "), "           "));
    }
    if (tool.sourceArchive !== undefined) {
      out.push(
        `  Source in the release: ${top}/${RUNTIME_SOURCE_FOLDER} in ${archive}`,
        wrap(
          "   ",
          `(${tool.sourceArchive.map((file) => `${file.file}: ${file.part}`).join("; ")})`.split(
            " ",
          ),
          "    ",
        ),
      );
    }
    out.push(`  Texts: ${tool.texts.map((name) => `T${ids.get(name)}`).join(", ")}`);
  }
  for (const [name, id] of ids) {
    out.push("", `---- Tool text T${id} ----`, "", cleanText(texts[name]));
  }
  out.push(
    "",
    "== Licence texts that the copyright files name ==",
    "",
    wrap(
      "",
      "The copyright files of the packages above point to these texts in /usr/share/common-licenses. The AppImage holds each one at that path (the texts of base-files of Ubuntu 22.04).".split(
        " ",
      ),
      "",
    ).trimStart(),
    "",
    wrap(
      "Licence texts in the AppImage:",
      list([
        ...licences.texts.map((name) => `${COMMON_DIR}/${name}`),
        ...[...licences.aliases.keys()].sort(compareText).map((name) => `${COMMON_DIR}/${name}`),
      ]),
      "  ",
    ),
  );
  for (const [alias, name] of [...licences.aliases].sort((a, b) => compareText(a[0], b[0]))) {
    out.push(`  ${alias} is ${name}`);
  }
  for (const name of licences.texts) {
    out.push(
      "",
      `---- ${COMMON_DIR}/${name} ----`,
      "",
      cleanText(texts[`common-licenses/${name}`]),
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
 * packages, the section names a library of each of REQUIRED_LIBRARIES, and,
 * when `exists` is given, each copyright file and each licence text of
 * usr/share/common-licenses that it names is in the image (`exists(path)` with
 * a path in the image). Returns an error text, or
 * undefined when the file passes.
 */
export function checkSystemNotices(text, exists) {
  const start = text.indexOf(`\n== ${SYSTEM_TITLE} ==\n`);
  if (start < 0) return `the notices file of the AppImage has no section "${SYSTEM_TITLE}"`;
  const count = Number(new RegExp(`^${SYSTEM_TITLE}: (\\d+)$`, "m").exec(text)?.[1] ?? 0);
  if (!(count > 0))
    return `the notices file of the AppImage counts no ${SYSTEM_TITLE.toLowerCase()}`;
  const section = text.slice(start);
  const names = [];
  for (const match of section.matchAll(/^ {2}Files: ((?:.*\n)(?: {9}.*\n)*)/gm)) {
    for (const path of match[1].split(/[\s,]+/).filter(Boolean)) names.push(basename(path));
  }
  for (const library of REQUIRED_LIBRARIES) {
    if (!names.some((name) => library.pattern.test(name))) {
      return `the notices file of the AppImage names no library of ${library.name}`;
    }
  }
  const copyrights = [...section.matchAll(/^ {2}Copyright file in the AppImage: (.+)$/gm)].map(
    (match) => match[1],
  );
  if (copyrights.length !== count) {
    return `the notices file of the AppImage counts ${count} packages, but names ${copyrights.length} copyright files`;
  }
  const listed = /^Licence texts in the AppImage:((?:.*\n)(?: {2}\S.*\n)*)/m.exec(section);
  const licenceTexts = (listed?.[1] ?? "")
    .split(/[\s,]+/)
    .filter((each) => each.startsWith(`${COMMON_DIR}/`));
  if (licenceTexts.length === 0) {
    return "the notices file of the AppImage names no licence text of usr/share/common-licenses";
  }
  // The place of the source of each GPL and LGPL part (#619).
  const copyleft = copyleftSourcesOfNotices(text);
  if (copyleft.packages.length === 0) {
    return `the notices file of the AppImage names no package of the classes ${SOURCE_CLASSES.join(" and ")}`;
  }
  const noPlace = copyleft.packages.filter((entry) => entry.archive === undefined);
  if (noPlace.length > 0) {
    return `the notices file of the AppImage gives no place in the source archive for ${noPlace.map((entry) => entry.package).join(", ")}`;
  }
  if (copyleft.runtime === undefined) {
    return "the notices file of the AppImage gives no place in the source archive for the source of the runtime";
  }
  const archives = new Set([
    ...copyleft.packages.map((entry) => entry.archive),
    copyleft.runtime.archive,
  ]);
  if (archives.size !== 1) {
    return `the notices file of the AppImage names more than one source archive: ${[...archives].join(", ")}`;
  }
  if (exists !== undefined) {
    const missing = copyrights.filter((path) => !exists(path));
    if (missing.length > 0) {
      return `the AppImage does not hold the copyright files ${missing.join(", ")}`;
    }
    const missingTexts = licenceTexts.filter((path) => !exists(path));
    if (missingTexts.length > 0) {
      return `the AppImage does not hold the licence texts ${missingTexts.join(", ")}`;
    }
  }
  return undefined;
}

/**
 * The entries of the classes of SOURCE_CLASSES in the notices file of an
 * AppImage, with the place of their source in the source archive (#619):
 * `[{ package, version, class, source, sourceVersion, folder, archive }]`.
 * `folder` and `archive` are undefined for an entry with no line "Source in
 * the release". The runtime gives `{ runtime: { folder, archive } }` when its
 * entry has that line.
 */
export function copyleftSourcesOfNotices(text) {
  const start = text.indexOf(`\n== ${SYSTEM_TITLE} ==\n`);
  const end = text.indexOf("\n== Files that the build of the AppImage makes ==\n");
  const packages = [];
  if (start < 0 || end < start) return { packages, runtime: undefined };
  for (const block of text.slice(start, end).split("\n\n")) {
    const head = /^(\S+) (\S+)\n {2}Class: (\S+)/.exec(block);
    if (head === null || !SOURCE_CLASSES.includes(head[3])) continue;
    const source = /^ {2}Source: (\S+) (\S+), /m.exec(block);
    const place = /^ {2}Source in the release: (\S+) in (\S+)$/m.exec(block);
    packages.push({
      package: head[1],
      version: head[2],
      class: head[3],
      source: source?.[1],
      sourceVersion: source?.[2],
      folder: place?.[1],
      archive: place?.[2],
    });
  }
  const tools = text.slice(end);
  const runtime = new RegExp(
    `^ {2}Source in the release: (\\S+/${RUNTIME_SOURCE_FOLDER}) in (\\S+)$`,
    "m",
  ).exec(tools);
  return {
    packages,
    runtime: runtime === null ? undefined : { folder: runtime[1], archive: runtime[2] },
  };
}

/** An error text when the notices file of the Debian package has the system section, else undefined. */
export function checkNoSystemNotices(text) {
  return text.includes(`== ${SYSTEM_TITLE} ==`) || new RegExp(`^${SYSTEM_TITLE}: `, "m").test(text)
    ? `the notices file of the Debian package has the section "${SYSTEM_TITLE}", but the package holds no system file`
    : undefined;
}

/**
 * The texts of scripts/notices/system-texts: the licence texts of the tools,
 * and each pinned text of common-licenses as "common-licenses/<name>". A
 * common text with another SHA-256 than its pin throws.
 */
export function toolTexts(data) {
  const texts = {};
  for (const tool of data.tools ?? []) {
    for (const name of tool.texts) texts[name] = readFileSync(join(TEXTS, name), "utf8");
  }
  for (const [name, sha256] of Object.entries(data.licenceTexts?.texts ?? {})) {
    const bytes = readFileSync(join(COMMON, name));
    const actual = createHash("sha256").update(bytes).digest("hex");
    if (actual !== sha256) {
      throw new NoticesError(
        `scripts/notices/system-texts/common-licenses/${name} has the SHA-256 ${actual}, not the pinned ${sha256}`,
      );
    }
    texts[`common-licenses/${name}`] = bytes.toString("utf8");
  }
  return texts;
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

/** The files of the AppDir by kind (see `kindOfFile`). */
export function filesByKind(appDir, options) {
  const kinds = { app: [], tool: [], build: [], copyright: [], package: [] };
  for (const path of filesOf(appDir)) kinds[kindOfFile(path, options)].push(path);
  return kinds;
}

function run(command, args) {
  return spawnSync(command, args, { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
}

function systemName() {
  const text = existsSync("/etc/os-release") ? readFileSync("/etc/os-release", "utf8") : "";
  return /^PRETTY_NAME="?([^"\n]*)"?$/m.exec(text)?.[1] ?? "Linux";
}

function fileSha256(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

/**
 * Adds the notices of the files of other projects to the notices file of the
 * AppDir, and the missing copyright files to the AppDir. Linux only, on the
 * build machine of the release. `log` prints a line; `warn` prints a warning.
 * It prints the full state first, then throws a NoticesError with each
 * failure. Returns `{ entries, version, sourceArchive }`: the entries of the
 * section, the version of the app and the file name of the source archive,
 * for scripts/appimage-sources.mjs.
 */
export function writeAppImageNotices({ appDir, productName, log, warn = log }) {
  const texts = toolTexts(JSON.parse(readFileSync(DATA, "utf8")));
  const desktops = readdirSync(appDir).filter((name) => name.endsWith(".desktop"));
  if (desktops.length !== 1)
    throw new NoticesError(`the AppDir has ${desktops.length} desktop files, not one`);
  const exec = /^Exec=(\S+)/m.exec(readFileSync(join(appDir, desktops[0]), "utf8"))?.[1];
  if (exec === undefined) throw new NoticesError("the desktop file of the AppDir names no program");
  const data = JSON.parse(readFileSync(DATA, "utf8"));
  const kinds = filesByKind(appDir, { exec: basename(exec), productName, data });
  log(
    `the AppDir holds ${kinds.app.length} files of the app, ${kinds.tool.length} of tools, ${kinds.build.length} made by the build, ${kinds.copyright.length} copyright files and ${kinds.package.length} files of system packages`,
  );
  const failures = [];
  const files = kinds.package;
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
  failures.push(...found.problems);
  const names = [...found.packages.keys()].sort(compareText);
  const query =
    names.length === 0
      ? { stdout: "", status: 0 }
      : run("dpkg-query", ["-W", "-f", QUERY_FORMAT, ...names]);
  if (query.error || query.status !== 0) {
    throw new NoticesError(`dpkg-query failed: ${query.error?.message ?? query.stderr.trim()}`);
  }
  const rows = query.stdout.split("\n").filter(Boolean).map(parseDpkgQuery);
  const copyrightTexts = new Map();
  const packages = [];
  for (const name of names) {
    const row = rows.find((each) => each.package === packageName(name));
    if (row === undefined) {
      failures.push(`dpkg-query gives no version of ${name}`);
      continue;
    }
    const pkg = packageName(name);
    const onMachine = join("/usr/share/doc", pkg, "copyright");
    const inImage = join(appDir, copyrightPath(pkg));
    const source = existsSync(inImage) ? inImage : existsSync(onMachine) ? onMachine : undefined;
    let text;
    if (source !== undefined) {
      if (statSync(source).size > LIMITS.textBytes) {
        failures.push(`the copyright file of ${pkg} has more than ${LIMITS.textBytes} bytes`);
      } else {
        text = readFileSync(source, "utf8");
        copyrightTexts.set(pkg, text);
        const named = copyleftWithoutText(text);
        if (named.length > 0) {
          failures.push(
            `the copyright file of ${pkg} names ${named.join(", ")}, but gives no path in /usr/share/common-licenses and no full licence text: the AppImage would hold no text of the licence. A person must find the licence text and ship it in the AppImage (see copyleftWithoutText in scripts/appimage-notices.mjs)`,
          );
        }
      }
    }
    const parsed = text === undefined ? undefined : parseCopyright(text);
    packages.push({
      ...row,
      package: pkg,
      files: found.packages.get(name),
      copyrightSha256: text === undefined ? undefined : textSha256(text),
      copyrightInImage: existsSync(inImage),
      copyrightOnMachine: existsSync(onMachine),
      licences:
        parsed === undefined
          ? undefined
          : parsed.format === "dep5"
            ? parsed.licences.join("; ")
            : "free text",
    });
  }
  const result = checkSystemPackages(packages, data);
  failures.push(...result.failures);
  // The licence texts that the copyright files of the image name.
  const licences = licenceTextsFor(
    [...new Set([...copyrightTexts.values()].flatMap(commonLicenceNames))].sort(compareText),
    data,
  );
  failures.push(...licences.failures);
  failures.push(
    ...checkTools(data, (path) => {
      const file = join(appDir, path);
      return existsSync(file) ? fileSha256(file) : undefined;
    }),
  );
  log(
    `${files.length} files of the AppImage come from ${packages.length} packages of the build machine:`,
  );
  for (const line of result.report) log(`  ${line}`);
  for (const path of kinds.tool) log(`  tool file: ${path}`);
  for (const path of kinds.build) log(`  build file: ${path}`);
  // A copyright file of a package with no file in the image (for example a
  // library that release-linux.mjs removed) stays; the log names it.
  for (const path of kinds.copyright) {
    const name = path.split("/")[3];
    if (!packages.some((pkg) => pkg.package === name))
      log(`  copyright file of no listed package: ${path}`);
  }
  log(
    `the copyright files name ${licences.texts.length} licence texts of ${COMMON_DIR}: ${[...licences.texts, ...licences.aliases.keys()].join(", ")}`,
  );
  for (const line of result.warnings) warn(line);
  if (failures.length > 0) {
    throw new NoticesError(
      `the notices of the AppImage fail (${failures.length}):\n${failures.map((each) => `  - ${each}`).join("\n")}`,
    );
  }
  for (const pkg of result.copies) {
    const target = join(appDir, copyrightPath(pkg));
    mkdirSync(join(target, ".."), { recursive: true });
    writeFileSync(target, copyrightTexts.get(pkg));
    log(`added ${copyrightPath(pkg)} to the AppDir`);
  }
  if (existsSync(join(appDir, COMMON_DIR)))
    throw new NoticesError(`the AppDir has ${COMMON_DIR} already`);
  mkdirSync(join(appDir, COMMON_DIR), { recursive: true });
  for (const name of licences.texts) {
    writeFileSync(join(appDir, COMMON_DIR, name), texts[`common-licenses/${name}`]);
  }
  for (const [alias, name] of licences.aliases) {
    symlinkSync(name, join(appDir, COMMON_DIR, alias));
  }
  log(
    `added ${licences.texts.length} licence texts and ${licences.aliases.size} links to ${COMMON_DIR}`,
  );
  const file = join(appDir, "usr", "lib", productName, NOTICES_FILE);
  if (!existsSync(file))
    throw new NoticesError(`the AppDir has no ${NOTICES_FILE} at usr/lib/${productName}`);
  const base = readFileSync(file, "utf8");
  // The first line of the notices file: "Third-party notices of <product> <version> ...".
  const version = new RegExp(
    `^${FIRST_LINE}${productName.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")} (\\S+)`,
  ).exec(base)?.[1];
  if (version === undefined) throw new NoticesError("the notices file names no version of the app");
  const text = addSystemSection(
    base,
    renderSystemSection(
      result.entries,
      data,
      texts,
      systemName(),
      { ...data.app, product: productName, version },
      licences,
    ),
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
  return {
    entries: result.entries,
    version,
    sourceArchive: sourceArchiveName(productName, version),
  };
}
