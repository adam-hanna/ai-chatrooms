// @vitest-environment node
// The tests of scripts/third-party-notices.mjs (#605) with a small invented
// tree: a package.json with node_modules, the output of `cargo tree` and the
// JSON of `cargo metadata`. No test runs cargo or reads the real
// node_modules, but the last test, which checks the data files of the
// repository.

import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import {
  APPS,
  allowedByName,
  androidEntries,
  authorName,
  cargoTreeArgs,
  checkNoticesFile,
  checkPackages,
  checkTargets,
  classifyText,
  cleanText,
  coveredApps,
  cratesOf,
  entryApps,
  FETCH_HINT,
  FIRST_LINE,
  INPUTS_LINE,
  inputsHash,
  isAndroidTarget,
  isLicenceName,
  isPhoneTarget,
  LIMITS,
  licenceFiles,
  licenceIds,
  lockPackages,
  longerThanKnown,
  normalizeExpression,
  npmPackagesOf,
  ownerLines,
  PHONE_OUT,
  PHONE_TARGETS,
  pathInText,
  phoneInputFiles,
  RELEASE_TARGETS,
  renderNotices,
  rustcInfo,
  rustStdEntry,
  sharedEntries,
  sharedFor,
  sizeProblem,
  targetsToCheck,
  vendoredOf,
  warningLines,
  warnsFor,
} from "./third-party-notices.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const MIT_GRANT =
  "Permission is hereby granted, free of charge, to any person obtaining a copy\nof this software. The above copyright notice and this permission notice shall be included in all copies.";
const MIT_FILE = `MIT License\n\nCopyright (c) Someone\n\n${MIT_GRANT}`;
const STANDARD = { MIT: "The standard MIT text.", "Apache-2.0": "The standard Apache text." };
const MIT_BODY =
  "Permission is hereby granted, free of charge, to any person obtaining a copy\nof this software.\n\nThe above copyright notice and this permission notice shall be\nincluded in all copies.";
const ISC_BODY =
  "Permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted, provided that the above copyright notice and this permission notice appear in all copies.";
const APACHE_BODY = "Licensed under the Apache License, Version 2.0 (the License).";
const GPL_BODY = "This program is free software under the GNU General Public License.";

let tree;

function write(path, text) {
  mkdirSync(join(path, ".."), { recursive: true });
  writeFileSync(path, text);
}

function npmPackage(folder, manifest, files = {}) {
  write(join(folder, "package.json"), JSON.stringify(manifest));
  for (const [name, text] of Object.entries(files)) {
    write(join(folder, name), text);
  }
}

/** A crate folder and its entry of `cargo metadata`. */
function crate(name, version, license, files = {}, extra = {}) {
  const folder = join(tree, "registry", `${name}-${version}`);
  write(join(folder, "Cargo.toml"), "");
  for (const [file, text] of Object.entries(files)) {
    write(join(folder, file), text);
  }
  return {
    id: `registry+${name}@${version}`,
    name,
    version,
    license,
    license_file: null,
    authors: [],
    manifest_path: join(folder, "Cargo.toml"),
    ...extra,
  };
}

function metadataOf(packages) {
  const app = {
    id: "path+app@1.0.0",
    name: "app",
    version: "1.0.0",
    license: "MIT",
    authors: [],
    manifest_path: join(tree, "app", "Cargo.toml"),
  };
  return { packages: [app, ...packages], workspace_members: [app.id], resolve: { root: app.id } };
}

function allowOf(...expressions) {
  return { allowed: expressions, waitForOwner: [] };
}

beforeEach(() => {
  tree = mkdtempSync(join(tmpdir(), "aichatrooms-notices-"));
});

afterEach(() => {
  rmSync(tree, { recursive: true, force: true });
});

describe("expressions and texts", () => {
  test("the old Cargo form and extra spaces become one form, in the same order", () => {
    expect(normalizeExpression("MIT/Apache-2.0")).toBe("MIT OR Apache-2.0");
    expect(normalizeExpression(" Apache-2.0 / MIT ")).toBe("Apache-2.0 OR MIT");
    expect(normalizeExpression("(MIT  OR Apache-2.0)\nAND Unicode-3.0")).toBe(
      "(MIT OR Apache-2.0) AND Unicode-3.0",
    );
    expect(normalizeExpression(undefined)).toBe("");
  });

  test("the IDs of an expression, with no operator and no exception", () => {
    expect(licenceIds("(MIT OR Apache-2.0) AND Unicode-3.0")).toEqual([
      "MIT",
      "Apache-2.0",
      "Unicode-3.0",
    ]);
    expect(licenceIds("Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT")).toEqual([
      "Apache-2.0",
      "MIT",
    ]);
  });

  test("a text gets LF line ends, no BOM, no space at a line end and no empty edge lines", () => {
    expect(cleanText("﻿\r\n\r\nLine 1  \r\nLine 2\t\r\n\r\n")).toBe("Line 1\nLine 2");
  });

  test("an author has no email address and no URL", () => {
    expect(authorName("Ada Lovelace <ada@example.com>")).toBe("Ada Lovelace");
    expect(authorName({ name: "Bob", email: "bob@example.com" })).toBe("Bob");
    expect(authorName("Carol (https://example.com)")).toBe("Carol");
  });
});

describe("the packages", () => {
  test("the crates of cargo tree, once each, with no member of the workspace", () => {
    const one = crate("one", "1.0.0", "MIT");
    const two = crate("two", "2.0.0", "Apache-2.0");
    const output = [
      "app v1.0.0 (/somewhere/app)",
      "two v2.0.0",
      "one v1.0.0",
      "two v2.0.0 (*)",
      "",
    ].join("\n");
    const crates = cratesOf(output, metadataOf([one, two]));
    expect(crates.map((c) => `${c.name} ${c.version}`)).toEqual(["one 1.0.0", "two 2.0.0"]);
  });

  test("a crate that cargo metadata does not have, or has twice, fails", () => {
    const one = crate("one", "1.0.0", "MIT");
    expect(() => cratesOf("lost v9.0.0\n", metadataOf([one]))).toThrow(/0 packages lost 9.0.0/);
    const twice = { ...one, id: "git+one@1.0.0" };
    expect(() => cratesOf("one v1.0.0\n", metadataOf([one, twice]))).toThrow(/2 packages/);
  });

  test("the npm packages: the dependencies and what they need, not the dev dependencies", () => {
    npmPackage(tree, {
      name: "the-app",
      dependencies: { a: "1" },
      optionalDependencies: { gone: "1" },
      devDependencies: { tool: "1" },
    });
    const modules = join(tree, "node_modules");
    npmPackage(
      join(modules, "a"),
      { name: "a", version: "1.0.0", license: "MIT", dependencies: { b: "2" } },
      { LICENSE: MIT_FILE },
    );
    // b in the folder of a, as pnpm and npm put a second version.
    npmPackage(join(modules, "a", "node_modules", "b"), {
      name: "b",
      version: "2.0.0",
      license: "MIT",
    });
    npmPackage(join(modules, "tool"), { name: "tool", version: "3.0.0", license: "GPL-3.0" });
    const names = npmPackagesOf(tree).map((p) => `${p.name} ${p.version}`);
    expect(names).toEqual(["a 1.0.0", "b 2.0.0"]);
  });

  test("the npm packages are sorted by name; an installed optional dependency is in the list", () => {
    npmPackage(tree, {
      name: "the-app",
      dependencies: { zeta: "1", alpha: "1" },
      optionalDependencies: { "@scope/native": "1", absent: "1" },
    });
    const modules = join(tree, "node_modules");
    npmPackage(join(modules, "zeta"), {
      name: "zeta",
      version: "1.0.0",
      license: "MIT",
      optionalDependencies: { "zeta-darwin": "1", "zeta-linux": "1" },
    });
    npmPackage(join(modules, "zeta-darwin"), { name: "zeta-darwin", version: "1.0.0" });
    npmPackage(join(modules, "alpha"), { name: "alpha", version: "1.0.0", license: "MIT" });
    npmPackage(join(modules, "@scope", "native"), { name: "@scope/native", version: "2.0.0" });
    const names = npmPackagesOf(tree).map((p) => p.name);
    expect(names).toEqual(["@scope/native", "alpha", "zeta", "zeta-darwin"]);
  });

  test("a crate with no source folder fails with the text that tells what to run", () => {
    const gone = {
      ...crate("gone", "1.0.0", "MIT"),
      manifest_path: join(tree, "nowhere", "Cargo.toml"),
    };
    expect(() => cratesOf("gone v1.0.0", metadataOf([gone]))).toThrow(
      `the source of the crate gone 1.0.0 is missing. ${FETCH_HINT}`,
    );
    expect(FETCH_HINT).toContain("run `pnpm notices` one time with the network");
  });

  test("an npm dependency that is not installed fails", () => {
    npmPackage(tree, { name: "the-app", dependencies: { missing: "1" } });
    expect(() => npmPackagesOf(tree)).toThrow(
      /missing \(a dependency of package.json\) is not installed/,
    );
  });

  test("a vendored file needs its source and its notice in the repository", () => {
    write(join(tree, "src", "qr.ts"), "// code");
    write(join(tree, "notices", "qr.txt"), "Copyright (c) QR author\n\nMIT text");
    const entry = {
      name: "qr-lib",
      version: "1.0.0",
      license: "MIT",
      source: "src/qr.ts",
      origin: "https://example.com/qr-lib",
      notice: "notices/qr.txt",
      use: "The encoder follows this library.",
    };
    const [file] = vendoredOf(tree, [entry]);
    expect(file.files[0].text).toBe("Copyright (c) QR author\n\nMIT text");
    expect(() => vendoredOf(tree, [{ ...entry, source: "src/gone.ts" }])).toThrow(
      /src\/gone.ts, which does not exist/,
    );
    expect(() => vendoredOf(tree, [{ ...entry, notice: "notices/gone.txt" }])).toThrow(
      /notice file notices\/gone.txt/,
    );
    expect(() => vendoredOf(tree, [{ ...entry, origin: "" }])).toThrow(/has no origin/);
    expect(() => vendoredOf(tree, [{ ...entry, use: undefined }])).toThrow(/has no use/);
    // A file that follows a library has no version of it.
    expect(vendoredOf(tree, [{ ...entry, version: undefined }])[0].version).toBe("");
  });
});

describe("the check", () => {
  test("a licence that is not on the allow list fails", () => {
    const pkg = crate("strict", "1.0.0", "GPL-3.0-only", {
      COPYING: "GNU GENERAL PUBLIC LICENSE Version 3",
    });
    const { problems } = checkPackages(
      cratesOf("strict v1.0.0", metadataOf([pkg])),
      allowOf("MIT"),
      STANDARD,
    );
    expect(problems).toEqual([
      'crate strict 1.0.0 has the licence "GPL-3.0-only", which is not on the allow list scripts/notices/allow.json',
    ]);
  });

  test("a package with no licence expression fails", () => {
    const pkg = crate("bare", "1.0.0", null, { LICENSE: MIT_FILE });
    const { problems } = checkPackages(
      cratesOf("bare v1.0.0", metadataOf([pkg])),
      allowOf("MIT"),
      STANDARD,
    );
    expect(problems).toEqual(["crate bare 1.0.0 has no licence expression"]);
  });

  test("no licence file: the standard text of each ID and the authors; no standard text fails", () => {
    const plain = crate(
      "plain",
      "1.0.0",
      "MIT/Apache-2.0",
      {},
      { authors: ["Ada <ada@example.com>"] },
    );
    const odd = crate("odd", "1.0.0", "Zlib");
    const crates = cratesOf("plain v1.0.0\nodd v1.0.0", metadataOf([plain, odd]));
    const { entries, problems } = checkPackages(
      crates,
      allowOf("MIT OR Apache-2.0", "Zlib"),
      STANDARD,
    );
    expect(problems).toEqual([
      "crate odd 1.0.0 has no licence file, and scripts/notices/texts/ has no standard text for Zlib",
    ]);
    const entry = entries.find((e) => e.name === "plain");
    expect(entry.texts).toEqual(["The standard MIT text.", "The standard Apache text."]);
    expect(entry.authorsNote).toContain("Authors from its package data: Ada.");
    expect(entry.authorsNote).not.toContain("example.com");
  });

  test("the licence files of a package: the names, the folder LICENSES and license-file", () => {
    const pkg = crate(
      "files",
      "1.0.0",
      "MIT",
      {
        "LICENSE-MIT": MIT_FILE,
        "COPYING.txt": "copying",
        "LICENSES/extra.txt": "extra",
        "docs/OWN-TERMS": "own terms",
        "README.md": "not a licence",
        "NOTICE.txt": "a notice",
        NOTICE: "   \n",
        "copying.rs": "// code",
      },
      { license_file: "docs/OWN-TERMS" },
    );
    const { entries } = checkPackages(
      cratesOf("files v1.0.0", metadataOf([pkg])),
      allowOf("MIT"),
      STANDARD,
    );
    expect(entries[0].texts).toEqual(["copying", MIT_FILE, "extra", "a notice", "own terms"]);
    expect(entries[0].nestedFiles).toEqual([]);
  });

  test("an expression that waits for the owner passes and is named", () => {
    const pkg = crate("mpl", "1.0.0", "MPL-2.0", { LICENSE: "Mozilla Public License Version 2.0" });
    const allow = { allowed: [], waitForOwner: [{ expression: "MPL-2.0" }] };
    const result = checkPackages(cratesOf("mpl v1.0.0", metadataOf([pkg])), allow, STANDARD);
    expect(result.problems).toEqual([]);
    expect(result.waiting).toEqual(["crate mpl 1.0.0: MPL-2.0"]);
  });

  test("a licence that the owner allowed for one crate by name; another crate with it fails", () => {
    const mpl = crate("mpl", "1.0.0", "MPL-2.0", { LICENSE: "Mozilla Public License Version 2.0" });
    const other = crate("other", "1.0.0", "MPL-2.0", {
      LICENSE: "Mozilla Public License Version 2.0",
    });
    const allow = {
      allowed: [],
      allowedFor: [{ kind: "crate", name: "mpl", expression: "MPL-2.0" }],
    };
    const result = checkPackages(
      cratesOf("mpl v1.0.0\nother v1.0.0", metadataOf([mpl, other])),
      allow,
      STANDARD,
    );
    expect(result.waiting).toEqual([]);
    expect(result.problems).toEqual([
      'crate other 1.0.0 has the licence "MPL-2.0", which is not on the allow list scripts/notices/allow.json',
    ]);
    // The entry allows only its licence, and only for its kind.
    const npm = { ...cratesOf("mpl v1.0.0", metadataOf([mpl]))[0], kind: "npm" };
    expect(checkPackages([npm], allow, STANDARD).problems).toEqual([
      'npm mpl 1.0.0 has the licence "MPL-2.0", which is not on the allow list scripts/notices/allow.json',
    ]);
    const gpl = crate("mpl", "1.0.0", "GPL-3.0-only", { LICENSE: "GNU GENERAL PUBLIC LICENSE" });
    expect(
      checkPackages(cratesOf("mpl v1.0.0", metadataOf([gpl])), allow, STANDARD).problems,
    ).toEqual([
      'crate mpl 1.0.0 has the licence "GPL-3.0-only", which is not on the allow list scripts/notices/allow.json',
    ]);
  });
});

describe("the text", () => {
  function sample() {
    const b = crate("b-crate", "1.0.0", "MIT", { LICENSE: MIT_FILE });
    const a = crate("a-crate", "0.1.0", "MIT", { LICENSE: `${MIT_FILE}\r\n` });
    const c = crate("c-crate", "2.0.0", "Apache-2.0", {}, { authors: ["Carol <c@example.com>"] });
    const crates = cratesOf(
      "b-crate v1.0.0\nc-crate v2.0.0\na-crate v0.1.0",
      metadataOf([a, b, c]),
    );
    npmPackage(tree, { name: "the-app", dependencies: { ui: "1" } });
    npmPackage(
      join(tree, "node_modules", "ui"),
      { name: "ui", version: "5.0.0", license: "MIT" },
      { "LICENSE.md": MIT_FILE },
    );
    write(join(tree, "src", "qr.ts"), "// code");
    write(join(tree, "notices", "qr.txt"), "QR notice");
    const vendored = vendoredOf(tree, [
      {
        name: "qr-lib",
        license: "MIT",
        source: "src/qr.ts",
        origin: "https://example.com/qr-lib",
        notice: "notices/qr.txt",
        use: "The encoder follows this library.",
      },
    ]);
    const packages = [...crates, ...npmPackagesOf(tree), ...vendored];
    const { entries, problems } = checkPackages(packages, allowOf("MIT", "Apache-2.0"), STANDARD);
    expect(problems).toEqual([]);
    return renderNotices({ product: "AI Chatrooms", version: "1.0.0", target: "x-test", entries });
  }

  test("sorted, one copy of each text, the counts, and no path of the tree", () => {
    const text = sample();
    expect(text.startsWith(`${FIRST_LINE}AI Chatrooms 1.0.0 (Rust target x-test)\n`)).toBe(true);
    expect(text).toContain("Rust crates in the program: 3\n");
    expect(text).toContain("npm packages in the user interface: 1\n");
    expect(text).toContain("Code of other projects in the source or the build of the app: 1\n");
    expect(text.indexOf("\na-crate 0.1.0\n")).toBeLessThan(text.indexOf("\nb-crate 1.0.0\n"));
    expect(text.indexOf("\nb-crate 1.0.0\n")).toBeLessThan(text.indexOf("\nc-crate 2.0.0\n"));
    // The three packages with the MIT file share text 1.
    expect(text.split(MIT_GRANT).length - 1).toBe(1);
    expect(text).toContain("Used by: crate a-crate 0.1.0, crate b-crate 1.0.0, npm ui 5.0.0\n");
    expect(text).toContain(
      "\nqr-lib\n  Licence: MIT\n  File: src/qr.ts\n  From: https://example.com/qr-lib\n  Use: The encoder follows this library.\n",
    );
    expect(text).toContain("QR notice");
    expect(text).toContain("The standard Apache text.");
    expect(text).toContain("Authors from its package data: Carol.");
    expect(text).not.toContain(tree);
    expect(text).not.toContain("\r");
    expect(text.endsWith("\n")).toBe(true);
  });

  test("the same tree gives the same bytes", () => {
    expect(sample()).toBe(sample());
  });

  test("the check of a package: the file, its first line and both counts", () => {
    const file = join(tree, "out", "THIRD-PARTY-NOTICES.txt");
    expect(checkNoticesFile(file)).toMatch(/has no THIRD-PARTY-NOTICES.txt/);
    write(file, sample());
    expect(checkNoticesFile(file)).toBeUndefined();
    write(file, "Some other file\n");
    expect(checkNoticesFile(file)).toMatch(/does not start with/);
    write(
      file,
      sample().replace(
        "npm packages in the user interface: 1",
        "npm packages in the user interface: 0",
      ),
    );
    expect(checkNoticesFile(file)).toMatch(/lists no npm packages in the user interface/);
  });
});

describe("the data of the repository", () => {
  const data = join(root, "scripts", "notices");
  const allow = JSON.parse(readFileSync(join(data, "allow.json"), "utf8"));
  // The MPL-2.0 crates of the Android phone app (#611), allowed by name
  // (owner decision of 2026-12-31). A fourth MPL-2.0 crate goes to the owner.
  const ANDROID_MPL = ["cssparser", "dtoa-short", "selectors"];
  // The libraries of Google under their own terms that the decoder of the
  // barcode plugin brought into the Android program (#611). #647 replaced
  // the decoder with ZXing core (owner decision of 2026-12-31): no allow
  // entry names them now, so each one fails on each target.
  const GOOGLE_TERMS = [
    ["com.google.android.gms:play-services-base", "LicenseRef-Android-SDK-License"],
    ["com.google.android.gms:play-services-basement", "LicenseRef-Android-SDK-License"],
    ["com.google.android.gms:play-services-tasks", "LicenseRef-Android-SDK-License"],
    ["com.google.android.odml:image", "LicenseRef-Android-SDK-License"],
    ["com.google.android.gms:play-services-mlkit-barcode-scanning", "LicenseRef-ML-Kit-Terms"],
    ["com.google.mlkit:barcode-scanning-common", "LicenseRef-ML-Kit-Terms"],
    ["com.google.mlkit:common", "LicenseRef-ML-Kit-Terms"],
    ["com.google.mlkit:vision-common", "LicenseRef-ML-Kit-Terms"],
    ["com.google.mlkit:vision-interfaces", "LicenseRef-ML-Kit-Terms"],
  ];

  test("no Android library under the terms of Google is allowed, on any target (#647)", () => {
    const texts = { "LicenseRef-Android-SDK-License": "t", "LicenseRef-ML-Kit-Terms": "t" };
    const library = (name, licence) => {
      const [group, artifact] = name.split(":");
      return { group, name: artifact, version: "9.9.9", licence };
    };
    const nine = GOOGLE_TERMS.map(([name, licence]) => library(name, licence));
    for (const target of ["aarch64-linux-android", "x86_64-linux-android", "aarch64-apple-ios"]) {
      expect(androidEntries({ libraries: nine }, allow, texts, target).problems).toEqual(
        GOOGLE_TERMS.map(
          ([name, licence]) =>
            `Android library ${name} 9.9.9 has the licence "${licence}", which is not on the allow list scripts/notices/allow.json`,
        ),
      );
    }
    expect(allow.allowedFor.filter((entry) => entry.kind === "maven")).toEqual([]);
  });

  test("MPL-2.0 only for option-ext and for the three Android crates, and not on another target (#611)", () => {
    const texts = Object.fromEntries(
      readdirSync(join(data, "texts")).map((name) => [
        name.slice(0, -4),
        cleanText(readFileSync(join(data, "texts", name), "utf8")),
      ]),
    );
    const mplFile = { LICENSE: readFileSync(join(data, "texts", "MPL-2.0.txt"), "utf8") };
    const problemsOf = (name, target, files = mplFile) => {
      const pkg = crate(name, "9.9.9", "MPL-2.0", files, {
        repository: `https://example.com/${name}`,
      });
      return checkPackages(cratesOf(`${name} v9.9.9`, metadataOf([pkg])), allow, texts, { target })
        .problems;
    };
    for (const name of ANDROID_MPL) {
      expect(problemsOf(name, "aarch64-linux-android"), name).toEqual([]);
      for (const target of ["aarch64-apple-ios", ...RELEASE_TARGETS]) {
        expect(problemsOf(name, target), `${name} ${target}`).toEqual([
          `crate ${name} 9.9.9 has the licence "MPL-2.0", which is not on the allow list scripts/notices/allow.json (allowedFor allows it by name only for aarch64-linux-android, not for ${target})`,
        ]);
      }
    }
    for (const target of [...PHONE_TARGETS, ...RELEASE_TARGETS]) {
      expect(problemsOf("option-ext", target), target).toEqual([]);
      // A fourth MPL-2.0 crate fails on each target.
      expect(problemsOf("fourth-mpl", target), target).toEqual([
        'crate fourth-mpl 9.9.9 has the licence "MPL-2.0", which is not on the allow list scripts/notices/allow.json',
      ]);
    }
    // selectors has no licence file: the standard text of Mozilla goes in
    // the notices, with the Source line.
    const selectors = crate(
      "selectors",
      "0.41.0",
      "MPL-2.0",
      {},
      {
        repository: "https://github.com/servo/stylo",
      },
    );
    const { entries, problems } = checkPackages(
      cratesOf("selectors v0.41.0", metadataOf([selectors])),
      allow,
      texts,
      { target: "aarch64-linux-android" },
    );
    expect(problems).toEqual([]);
    const text = renderNotices({ product: "P", version: "1", target: "t", entries });
    expect(text).toContain(
      "\nselectors 0.41.0\n  Licence: MPL-2.0\n  Source: https://github.com/servo/stylo\n          https://crates.io/crates/selectors/0.41.0\n",
    );
    expect(text).toContain("Mozilla Public License Version 2.0");
    expect(text).toContain("8. Litigation");
  });
  test("the reviewed Android libraries: sorted, each file present and used, each licence allowed (#611)", () => {
    const reviewed = JSON.parse(readFileSync(join(data, "android-libraries.json"), "utf8"));
    const keys = reviewed.libraries.map((l) => `${l.group}:${l.name}:${l.version}`);
    expect(keys).toEqual([...keys].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0)));
    expect(new Set(keys).size).toBe(keys.length);
    const named = new Set();
    for (const library of reviewed.libraries) {
      expect(library.pom, keys).toBeTruthy();
      expect(normalizeExpression(library.licence)).toBe(library.licence);
      for (const path of library.files ?? []) {
        expect(path.startsWith("android/"), path).toBe(true);
        expect(existsSync(join(data, path)), path).toBe(true);
        named.add(path);
      }
    }
    // Each file of scripts/notices/android/ is the text of a library.
    const walk = (folder) =>
      readdirSync(join(data, folder), { withFileTypes: true }).flatMap((each) =>
        each.isDirectory() ? walk(`${folder}/${each.name}`) : [`${folder}/${each.name}`],
      );
    expect(walk("android").sort()).toEqual([...named].sort());
    // Each licence is on the allow list, or allowed by name.
    const texts = Object.fromEntries(
      readdirSync(join(data, "texts")).map((name) => [
        name.slice(0, -4),
        readFileSync(join(data, "texts", name), "utf8"),
      ]),
    );
    const target = "aarch64-linux-android";
    const waiting = reviewed.libraries.filter(
      (l) =>
        l.licence.startsWith("LicenseRef-") &&
        !allowedByName(allow, { kind: "maven", name: `${l.group}:${l.name}` }, l.licence, target),
    );
    expect(androidEntries(reviewed, allow, texts, target).problems).toEqual(
      waiting.map(
        (l) =>
          `Android library ${l.group}:${l.name} ${l.version} has the licence "${l.licence}", which is not on the allow list scripts/notices/allow.json`,
      ),
    );
    // Code of another project that the POM does not name (review of the class
    // packages of the .apk): androidx.webkit holds Chromium under BSD-3-Clause.
    const webkit = reviewed.libraries.find((l) => l.group === "androidx.webkit");
    expect(webkit.licence).toBe("Apache-2.0 AND BSD-3-Clause");
    expect(webkit.files).toEqual(["android/chromium-LICENSE.txt"]);
    expect(readFileSync(join(data, "android/chromium-LICENSE.txt"), "utf8")).toMatch(
      /Copyright \d{4} The Chromium Authors[\s\S]*Neither the name of Google LLC/,
    );
    expect(reviewed.about.join(" ")).toContain("Also read the class packages of the .apk");
    // Each library is under an open-source licence: no LicenseRef (#647).
    expect(reviewed.libraries.filter((l) => /LicenseRef-/.test(l.licence))).toEqual([]);
    expect(reviewed.licenceTexts).toBeUndefined();
    // The decoder of the camera scan (#647): ZXing core, with the NOTICE of
    // its source repository (the jar has none; its encoders come from Barcode4J).
    const zxing = reviewed.libraries.find((l) => l.group === "com.google.zxing");
    expect(zxing.licence).toBe("Apache-2.0");
    expect(zxing.files).toEqual(["android/zxing-core-3.5.3-NOTICE.txt"]);
    expect(readFileSync(join(data, zxing.files[0]), "utf8")).toMatch(
      /NOTICES FOR BARCODE4J[\s\S]*Copyright 2002-2010 Jeremias/,
    );
  });

  // The licence IDs of each list of an allow file (allowed, allowedFor,
  // waitForOwner) that are not on its list gpl3Compatible. An entry of
  // allowedFor only for other targets than Linux is not in the AppImage.
  const notGpl3Compatible = (file) =>
    [
      ...file.allowed,
      ...file.allowedFor
        .filter((e) => e.targets === undefined || e.targets.includes("x86_64-unknown-linux-gnu"))
        .map((e) => e.expression),
      ...(file.waitForOwner ?? []).map((e) => e.expression),
    ]
      .flatMap(licenceIds)
      .filter((id) => !file.gpl3Compatible.includes(id));

  test("the allow list is sorted, has each expression once, and no copyleft licence in allowed", () => {
    const sorted = [...allow.allowed].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    expect(allow.allowed).toEqual(sorted);
    expect(new Set(allow.allowed).size).toBe(allow.allowed.length);
    for (const expression of allow.allowed) {
      expect(normalizeExpression(expression)).toBe(expression);
      expect(licenceIds(expression).filter((id) => /GPL|MPL|EUPL|CDDL|EPL|OSL/.test(id))).toEqual(
        [],
      );
    }
    for (const entry of allow.waitForOwner) {
      expect(allow.allowed).not.toContain(entry.expression);
    }
    // Each licence that is allowed for one package names the decision of the
    // owner.
    for (const entry of allow.allowedFor) {
      expect(allow.allowed).not.toContain(entry.expression);
      const decision = ANDROID_MPL.includes(entry.name)
        ? /^owner decision of 2026-12-31$/
        : /^owner decision of \d{4}-\d{2}-\d{2}$/;
      expect(entry.decision).toMatch(decision);
      expect(entry.reason.length).toBeGreaterThan(20);
    }
    expect(allow.allowedFor.map((e) => `${e.kind} ${e.name}: ${e.expression}`)).toEqual([
      "crate option-ext: MPL-2.0",
      ...ANDROID_MPL.map((name) => `crate ${name}: MPL-2.0`),
    ]);
    // option-ext is in the program of each target; the three only on Android.
    expect(allow.allowedFor.map((e) => [e.name, e.targets])).toEqual([
      ["option-ext", undefined],
      ...ANDROID_MPL.map((name) => [name, ["aarch64-linux-android"]]),
    ]);
    // Each licence that the app may ship is compatible with the GPL 3 (#607).
    expect(notGpl3Compatible(allow)).toEqual([]);
    // A licence that waits for the owner can ship after a word of the owner,
    // so it counts too (#619).
    expect(notGpl3Compatible({ ...allow, waitForOwner: [{ expression: "GPL-2.0-only" }] })).toEqual(
      ["GPL-2.0-only"],
    );
  });

  test("the Tauri overlay puts the file of the script in the resources", () => {
    const overlay = JSON.parse(
      readFileSync(join(root, "src-tauri", "tauri.notices.conf.json"), "utf8"),
    );
    expect(overlay.bundle.resources).toEqual({
      "target/third-party-notices/THIRD-PARTY-NOTICES.txt": "THIRD-PARTY-NOTICES.txt",
    });
  });

  test("each vendored entry names a file of the repository", () => {
    const vendored = JSON.parse(readFileSync(join(data, "vendored.json"), "utf8"));
    expect(() => vendoredOf(root, vendored.files)).not.toThrow();
  });

  test("the copied Kotlin of the scan is only in the notices of the Android program (#647)", () => {
    const vendored = JSON.parse(readFileSync(join(data, "vendored.json"), "utf8"));
    const entries = vendoredOf(root, vendored.files);
    const kotlin = "mobile/plugins/scan/android/src/main/java/ScanPlugin.kt";
    const sources = (target) => sharedFor(entries, target).map((entry) => entry.source);
    expect(sources("aarch64-linux-android")).toContain(kotlin);
    for (const target of [...RELEASE_TARGETS, "aarch64-apple-ios"]) {
      expect(sources(target), target).not.toContain(kotlin);
      // Each other copied code is in each program.
      expect(sources(target), target).toHaveLength(entries.length - 1);
    }
    // Other shared entries pass for each target.
    const npm = { kind: "npm", name: "a", targets: ["x"] };
    expect(sharedFor([npm], "aarch64-apple-darwin")).toEqual([npm]);
    // targets must be a list of Rust targets.
    for (const targets of [[], "aarch64-linux-android", [""], [1]]) {
      expect(() => vendoredOf(root, [{ ...vendored.files[0], targets }])).toThrow(
        /targets that are not a list of Rust targets/,
      );
    }
  });

  test("the notice of the QR encoder is the notice in the comment of qr.ts", () => {
    const vendored = JSON.parse(readFileSync(join(data, "vendored.json"), "utf8"));
    const qr = vendoredOf(root, vendored.files).find(
      (f) => f.source === "src/features/remote/qr.ts",
    );
    expect(qr?.license).toBe("MIT");
    const comment = readFileSync(join(root, qr.source), "utf8")
      .split("\n")
      .filter((line) => line.startsWith("//"))
      .map((line) => line.replace(/^\/\/ ?/, ""))
      .join("\n");
    expect(comment).toContain(qr.files[0].text);
  });
});

describe("licence files in subfolders", () => {
  function nestedCrate(extra = {}) {
    return crate(
      "deep",
      "1.0.0",
      "Apache-2.0 AND ISC",
      {
        LICENSE: APACHE_BODY,
        "third_party/fiat/LICENSE": `Copyright fiat\n\n${APACHE_BODY}`,
        "src/polyfill/once_cell/LICENSE-MIT": MIT_BODY,
        "src/other/COPYING": MIT_BODY,
        "src/copying.rs": "// code, not a licence",
        ".github/workflows/license.yml": "name: licence",
        "tests/data/NOTICE": "a test notice",
        "vendor/c-lib/COPYING": GPL_BODY,
        "node_modules/inner/LICENSE": "another package",
        "LICENSES/extra.txt": ISC_BODY,
      },
      extra,
    );
  }

  // The review of the notice of the tests, which has no licence that the script knows.
  const ACCEPT = [
    {
      kind: "crate",
      name: "deep",
      version: "1.0.0",
      path: "tests/data/NOTICE",
      licence: "MIT",
      reason: "test",
    },
  ];
  const UNKNOWN =
    "crate deep 1.0.0: the script does not know the licence of the text tests/data/NOTICE. Review the text, and add an entry to scripts/notices/accept.json";

  test("each licence file of each subfolder, sorted by path, after the own files", () => {
    nestedCrate();
    const folder = join(tree, "registry", "deep-1.0.0");
    symlinkSync(join(tree, "registry"), join(folder, "loop"));
    const files = licenceFiles(folder, undefined, ["vendor"]);
    expect(files.map((f) => [f.name, f.nested])).toEqual([
      ["LICENSE", false],
      ["LICENSES/extra.txt", false],
      ["src/other/COPYING", true],
      ["src/polyfill/once_cell/LICENSE-MIT", true],
      ["tests/data/NOTICE", true],
      ["third_party/fiat/LICENSE", true],
    ]);
    // With no skip rule, the folder vendor counts too.
    expect(licenceFiles(folder).map((f) => f.name)).toContain("vendor/c-lib/COPYING");
  });

  test("a code file with a licence name is not a licence file", () => {
    expect(isLicenceName("LICENSE-MIT")).toBe(true);
    expect(isLicenceName("COPYING.txt")).toBe(true);
    expect(isLicenceName("LICENSE.md")).toBe(true);
    expect(isLicenceName("copying.rs")).toBe(false);
    expect(isLicenceName("license.yml")).toBe(false);
    expect(isLicenceName("license.d.ts")).toBe(false);
  });

  test("the licence of a text", () => {
    expect(classifyText(APACHE_BODY)).toEqual(["Apache-2.0"]);
    expect(classifyText(MIT_BODY)).toEqual(["MIT"]);
    expect(classifyText(GPL_BODY)).toEqual(["GPL"]);
    expect(
      classifyText("UNICODE, INC. LICENSE AGREEMENT - DATA FILES AND SOFTWARE\n\nUnicode Data"),
    ).toEqual(["Unicode-DFS-2016"]);
    expect(classifyText("UNICODE LICENSE V3\n\nCOPYRIGHT AND PERMISSION NOTICE")).toEqual([
      "Unicode-3.0",
    ]);
    expect(
      classifyText(
        "Permission to use, copy, modify, and/or distribute this software for any\npurpose with or without fee is hereby granted, provided that the above\ncopyright notice and this permission notice appear in all copies.",
      ),
    ).toEqual(["ISC"]);
    expect(
      classifyText(
        "Redistribution and use in source and binary forms, with or without modification. Neither the name of the author",
      ),
    ).toEqual(["BSD-3-Clause"]);
    expect(
      classifyText("Redistribution and use in source and binary forms, are permitted"),
    ).toEqual(["BSD-2-Clause"]);
    expect(classifyText("Mozilla Public License Version 2.0")).toEqual(["MPL-2.0"]);
    expect(classifyText("Our own terms of use.")).toEqual([]);
  });

  test("the check: a named licence passes, a licence by itself on the list passes, other ones fail", () => {
    const pkg = nestedCrate();
    const crates = cratesOf("deep v1.0.0", metadataOf([pkg]));
    const allow = allowOf("Apache-2.0 AND ISC", "MIT");
    const rule = {
      kind: "crate",
      name: "deep",
      version: "1.0.0",
      folder: "vendor",
      reason: "test",
    };
    const passed = checkPackages(crates, allow, STANDARD, { skip: [rule], accept: ACCEPT });
    expect(passed.problems).toEqual([]);
    // Apache-2.0 is in the expression; MIT is on the list by itself.
    expect([...passed.used].sort()).toEqual(["Apache-2.0 AND ISC", "MIT"]);
    expect([...passed.usedRules]).toEqual([rule]);
    expect([...passed.usedAccepts]).toEqual(ACCEPT);

    // With no entry in accept.json, the notice of the tests fails the run.
    const unreviewed = checkPackages(crates, allow, STANDARD, { skip: [rule] });
    expect(unreviewed.problems).toEqual([UNKNOWN]);

    const failed = checkPackages(crates, allowOf("Apache-2.0 AND ISC"), STANDARD);
    expect(failed.problems).toEqual([
      "crate deep 1.0.0 has the licence MIT in src/other/COPYING; its package data does not name it, and the allow list scripts/notices/allow.json does not have it by itself",
      "crate deep 1.0.0 has the licence MIT in src/polyfill/once_cell/LICENSE-MIT; its package data does not name it, and the allow list scripts/notices/allow.json does not have it by itself",
      UNKNOWN,
      "crate deep 1.0.0 has the licence GPL in vendor/c-lib/COPYING; its package data does not name it, and the allow list scripts/notices/allow.json does not have it by itself",
    ]);
  });

  test("a skip rule with unlessFeature does not apply when the build turns the feature on", () => {
    const pkg = nestedCrate();
    const rule = {
      kind: "crate",
      name: "deep",
      version: "1.0.0",
      folder: "vendor",
      unlessFeature: "vendored",
      reason: "test",
    };
    const metadata = metadataOf([pkg]);
    metadata.resolve.nodes = [{ id: pkg.id, features: ["default", "vendored"] }];
    const result = checkPackages(
      cratesOf("deep v1.0.0", metadata),
      allowOf("Apache-2.0 AND ISC", "MIT"),
      STANDARD,
      { skip: [rule], accept: ACCEPT },
    );
    expect(result.notes).toEqual([
      "the skip rule of crate deep 1.0.0 for vendor does not apply: the build turns on its feature vendored",
    ]);
    expect(result.problems).toEqual([
      "crate deep 1.0.0 has the licence GPL in vendor/c-lib/COPYING; its package data does not name it, and the allow list scripts/notices/allow.json does not have it by itself",
    ]);
    // Another version of the package does not match the rule.
    const other = checkPackages(
      cratesOf("deep v1.0.0", metadataOf([pkg])),
      allowOf("Apache-2.0 AND ISC", "MIT"),
      STANDARD,
      { skip: [{ ...rule, version: "2.0.0" }], accept: ACCEPT },
    );
    expect(other.usedRules.size).toBe(0);
  });

  test("the text: each path of a subfolder with its text, one copy of a text", () => {
    const pkg = nestedCrate();
    const rule = { kind: "crate", name: "deep", version: "1.0.0", folder: "vendor", reason: "t" };
    const { entries } = checkPackages(
      cratesOf("deep v1.0.0", metadataOf([pkg])),
      allowOf("Apache-2.0 AND ISC", "MIT"),
      STANDARD,
      { skip: [rule], accept: ACCEPT },
    );
    const text = renderNotices({ product: "P", version: "1", target: "t", entries });
    expect(text).toContain(
      [
        "deep 1.0.0",
        "  Licence: Apache-2.0 AND ISC",
        "  Texts: 1, 2",
        "  Texts in subfolders:",
        "    src/other/COPYING: 3",
        "    src/polyfill/once_cell/LICENSE-MIT: 3",
        "    tests/data/NOTICE: 4",
        "    third_party/fiat/LICENSE: 5",
        "",
      ].join("\n"),
    );
    expect(text.split(MIT_BODY).length - 1).toBe(1);
    expect(text).not.toContain("vendor/c-lib");
    expect(text).not.toContain("another package");
  });
});

describe("the parts of the run", () => {
  test("the arguments of cargo tree: each depth, normal edges with no macro, the target", () => {
    expect(cargoTreeArgs("src-tauri/Cargo.toml", "app@1.0.0", "x86_64-pc-windows-msvc")).toEqual([
      "tree",
      "--locked",
      "--manifest-path",
      "src-tauri/Cargo.toml",
      "--package",
      "app@1.0.0",
      "--target",
      "x86_64-pc-windows-msvc",
      "--edges",
      "normal,no-proc-macro",
      "--prefix",
      "none",
      "--format",
      "{p}",
    ]);
  });

  test("a desktop file checks the desktop targets; a phone file only its target (#611)", () => {
    expect(RELEASE_TARGETS).toEqual([
      "aarch64-apple-darwin",
      "x86_64-pc-windows-msvc",
      "x86_64-unknown-linux-gnu",
    ]);
    // The targets of the jobs `android` and `ios` of release.yml (#611).
    expect(PHONE_TARGETS).toEqual(["aarch64-linux-android", "aarch64-apple-ios"]);
    const desktop = RELEASE_TARGETS.map((target) => `desktop ${target}`);
    for (const target of [...RELEASE_TARGETS, "aarch64-unknown-linux-gnu"]) {
      const targets = targetsToCheck(target).map((each) => `${each.app} ${each.target}`);
      expect(targets[0]).toBe(`desktop ${target}`);
      expect([...targets].sort()).toEqual([...new Set([`desktop ${target}`, ...desktop])].sort());
    }
    for (const target of [...PHONE_TARGETS, "x86_64-linux-android", "aarch64-apple-ios-sim"]) {
      expect(targetsToCheck(target)).toEqual([{ app: "phone", target }]);
    }
  });

  test("--check: each release target of one app or of both, and which apps a run covers", () => {
    const names = (builds) => builds.map((each) => `${each.app} ${each.target}`);
    expect(names(checkTargets("phone"))).toEqual(PHONE_TARGETS.map((t) => `phone ${t}`));
    expect(names(checkTargets("desktop"))).toEqual(RELEASE_TARGETS.map((t) => `desktop ${t}`));
    expect(names(checkTargets("all"))).toEqual([
      ...RELEASE_TARGETS.map((t) => `desktop ${t}`),
      ...PHONE_TARGETS.map((t) => `phone ${t}`),
    ]);
    expect(() => checkTargets("tablet")).toThrow(/desktop, phone or all/);
    expect(coveredApps(checkTargets("all"))).toEqual(["desktop", "phone"]);
    expect(coveredApps(checkTargets("phone"))).toEqual(["phone"]);
    expect(coveredApps(targetsToCheck("x86_64-pc-windows-msvc"))).toEqual(["desktop"]);
    // One phone target is not the whole phone app.
    expect(coveredApps(targetsToCheck("aarch64-linux-android"))).toEqual([]);
  });

  test("an unused entry warns only from a run that checked each app that it is for", () => {
    const locks = {
      desktop: lockPackages(
        '[[package]]\nname = "both"\nversion = "1.0.0"\n\n[[package]]\nname = "glib"\nversion = "0.22.0"\n',
      ),
      phone: lockPackages(
        '[[package]]\nname = "both"\nversion = "1.0.0"\n\n[[package]]\nname = "jni"\nversion = "0.21.1"\nsource = "registry"\n',
      ),
    };
    expect([...locks.phone].sort()).toEqual(["both", "both@1.0.0", "jni", "jni@0.21.1"]);
    expect(entryApps("crate", "glib@0.22.0", locks)).toEqual(["desktop"]);
    expect(entryApps("crate", "jni", locks)).toEqual(["phone"]);
    expect(entryApps("crate", "both@1.0.0", locks)).toEqual(["desktop", "phone"]);
    expect(entryApps("crate", "gone@1.0.0", locks)).toEqual([]);
    expect(entryApps("npm", "react@19.0.0", locks)).toEqual(["desktop", "phone"]);
    expect(entryApps("licence", "MIT", locks)).toEqual(["desktop", "phone"]);
    expect(warnsFor(["desktop"], ["desktop"])).toBe(true);
    expect(warnsFor(["phone"], ["desktop"])).toBe(false);
    expect(warnsFor(["desktop", "phone"], ["desktop"])).toBe(false);
    expect(warnsFor(["desktop", "phone"], ["desktop", "phone"])).toBe(true);
    expect(warnsFor([], ["phone"])).toBe(true);
    expect(warnsFor([], [])).toBe(false);
  });

  test("an allowedFor entry with targets allows its licence only in the program of those targets", () => {
    const pkg = crate("mpl", "1.0.0", "MPL-2.0", { LICENSE: "Mozilla Public License Version 2.0" });
    const allow = {
      allowed: [],
      waitForOwner: [],
      allowedFor: [
        { kind: "crate", name: "mpl", expression: "MPL-2.0", targets: ["aarch64-linux-android"] },
      ],
    };
    const crates = cratesOf("mpl v1.0.0", metadataOf([pkg]));
    const on = (target) => checkPackages(crates, allow, STANDARD, { target }).problems;
    expect(on("aarch64-linux-android")).toEqual([]);
    expect(on("aarch64-apple-ios")).toEqual([
      'crate mpl 1.0.0 has the licence "MPL-2.0", which is not on the allow list scripts/notices/allow.json (allowedFor allows it by name only for aarch64-linux-android, not for aarch64-apple-ios)',
    ]);
    expect(on(undefined)).toHaveLength(1);
    // With no targets, the entry allows it in each program.
    const anyTarget = { ...allow, allowedFor: [{ ...allow.allowedFor[0], targets: undefined }] };
    expect(checkPackages(crates, anyTarget, STANDARD, { target: "x" }).problems).toEqual([]);
  });

  test("the Android libraries: allowed licences, by-name entries, texts and NOTICE content (#611)", () => {
    const allow = {
      allowed: ["Apache-2.0"],
      waitForOwner: [],
      allowedFor: [
        {
          kind: "maven",
          name: "com.example:terms",
          expression: "LicenseRef-Example-Terms",
          targets: ["aarch64-linux-android"],
        },
      ],
    };
    const reviewed = {
      licenceTexts: { "LicenseRef-Example-Terms": "The Example terms: https://example.com/terms" },
      libraries: [
        { group: "androidx.core", name: "core", version: "1.9.0", licence: "Apache-2.0" },
        {
          group: "com.fasterxml.jackson.core",
          name: "jackson-core",
          version: "2.15.3",
          licence: "Apache-2.0 AND MIT",
          standardTexts: ["Apache-2.0"],
          files: ["android/jackson-NOTICE.txt", "android/jackson-NOTICE.txt"],
        },
        {
          group: "com.example",
          name: "terms",
          version: "1.0.0",
          licence: "LicenseRef-Example-Terms",
        },
      ],
    };
    allow.allowed.push("Apache-2.0 AND MIT");
    const files = {
      "android/jackson-NOTICE.txt":
        "# Jackson JSON processor\n\nJackson is a high-performance JSON processor.\n",
    };
    const readFile = (path) => {
      if (files[path] === undefined) throw new Error("no such file");
      return files[path];
    };
    const android = androidEntries(reviewed, allow, STANDARD, "aarch64-linux-android", readFile);
    expect(android.problems).toEqual([]);
    expect([...android.used].sort()).toEqual([
      "Apache-2.0",
      "Apache-2.0 AND MIT",
      "maven com.example:terms: LicenseRef-Example-Terms",
    ]);
    expect(android.entries.map((e) => [e.name, e.version, e.texts.length])).toEqual([
      ["androidx.core:core", "1.9.0", 1],
      ["com.fasterxml.jackson.core:jackson-core", "2.15.3", 2],
      ["com.example:terms", "1.0.0", 1],
    ]);
    const text = renderNotices({
      product: "P",
      version: "1",
      target: "aarch64-linux-android",
      entries: android.entries,
    });
    expect(text).toContain("Android libraries in the program: 3\n");
    expect(text).toContain(
      "\n== Android libraries in the program ==\n\nandroidx.core:core 1.9.0\n",
    );
    // The Apache text once, used by both Apache libraries; the NOTICE content.
    expect(text.split("The standard Apache text.").length).toBe(2);
    expect(text).toContain(
      "Used by: library androidx.core:core 1.9.0,\n  library com.fasterxml.jackson.core:jackson-core 2.15.3\n\nThe standard Apache text.",
    );
    expect(text).toContain("Jackson is a high-performance JSON processor.");
    expect(text).toContain("The Example terms: https://example.com/terms");
    // The by-name entry is only for Android; an unknown licence and a missing text fail.
    expect(
      androidEntries(reviewed, allow, STANDARD, "aarch64-linux-android", () => {
        throw new Error("no such file");
      }).problems,
    ).toEqual([
      "Android library com.fasterxml.jackson.core:jackson-core 2.15.3: cannot read scripts/notices/android/jackson-NOTICE.txt: no such file",
      "Android library com.fasterxml.jackson.core:jackson-core 2.15.3: cannot read scripts/notices/android/jackson-NOTICE.txt: no such file",
    ]);
    expect(
      androidEntries(reviewed, allow, STANDARD, "x86_64-linux-android", readFile).problems,
    ).toEqual([
      'Android library com.example:terms 1.0.0 has the licence "LicenseRef-Example-Terms", which is not on the allow list scripts/notices/allow.json (allowedFor allows it by name only for aarch64-linux-android, not for x86_64-linux-android)',
    ]);
    const unknown = {
      libraries: [{ group: "g", name: "n", version: "1", licence: "EPL-2.0" }],
    };
    expect(androidEntries(unknown, allow, STANDARD, "aarch64-linux-android").problems).toEqual([
      'Android library g:n 1 has the licence "EPL-2.0", which is not on the allow list scripts/notices/allow.json',
      "Android library g:n 1: no text of EPL-2.0 in scripts/notices/texts/ or in licenceTexts of scripts/notices/android-libraries.json",
      "Android library g:n 1 has no licence text",
    ]);
    // Only an Android target has the section; another file has no such line.
    expect(isAndroidTarget("aarch64-linux-android")).toBe(true);
    expect(isAndroidTarget("x86_64-linux-android")).toBe(true);
    expect(isAndroidTarget("aarch64-apple-ios")).toBe(false);
    expect(isAndroidTarget("x86_64-unknown-linux-gnu")).toBe(false);
    expect(renderNotices({ product: "P", version: "1", target: "t", entries: [] })).not.toContain(
      "Android libraries",
    );
  });

  test("a reviewed text entry can add the standard texts that the file refers to (#611)", () => {
    const pkg = crate("cesu", "1.0.0", "Apache-2.0 OR MIT", {
      "COPYRIGHT-RUST.txt": `Licensed under the Apache License, Version 2.0 or the MIT license.\n\n${MIT_FILE}`,
    });
    const crates = cratesOf("cesu v1.0.0", metadataOf([pkg]));
    const entry = (standardTexts) => ({
      kind: "crate",
      name: "cesu",
      version: "1.0.0",
      path: "COPYRIGHT-RUST.txt",
      licence: "Apache-2.0 OR MIT",
      standardTexts,
      reason: "A test.",
    });
    const allow = { allowed: ["Apache-2.0 OR MIT"], waitForOwner: [] };
    const added = checkPackages(crates, allow, STANDARD, {
      accept: [entry(["Apache-2.0", "MIT"])],
    });
    expect(added.problems).toEqual([]);
    expect(added.entries[0].texts).toHaveLength(3);
    expect(added.entries[0].texts.slice(1)).toEqual([STANDARD["Apache-2.0"], STANDARD.MIT]);
    const plain = checkPackages(crates, allow, STANDARD, { accept: [entry(undefined)] });
    expect(plain.entries[0].texts).toHaveLength(1);
    const missing = checkPackages(crates, allow, STANDARD, { accept: [entry(["Zlib"])] });
    expect(missing.problems).toEqual([
      "crate cesu 1.0.0: its entry of scripts/notices/accept.json names the standard text Zlib, which scripts/notices/texts/ does not have",
    ]);
  });

  test("the phone file has the SHA-256 of its inputs; the desktop file has none (#611)", () => {
    const files = phoneInputFiles();
    for (const file of [
      "mobile/src-tauri/Cargo.lock",
      "mobile/src-tauri/Cargo.toml",
      "package.json",
      "pnpm-lock.yaml",
      "rust-toolchain.toml",
      "scripts/third-party-notices.mjs",
      "scripts/android-libraries.mjs",
      "scripts/notices/allow.json",
      "scripts/notices/android-libraries.json",
      "scripts/notices/texts/Apache-2.0.txt",
    ]) {
      expect(files, file).toContain(file);
    }
    expect(files).toEqual([...files].sort());
    expect(inputsHash()).toMatch(/^[0-9a-f]{64}$/);
    // Another byte in one input gives another hash.
    const copy = mkdtempSync(join(tmpdir(), "aichatrooms-inputs-"));
    try {
      for (const file of files) {
        mkdirSync(dirname(join(copy, file)), { recursive: true });
        writeFileSync(join(copy, file), readFileSync(join(root, file)));
      }
      expect(inputsHash(copy)).toBe(inputsHash());
      // Each input counts, also the toolchain and the manifest (review round 2).
      for (const file of [
        "mobile/src-tauri/Cargo.lock",
        "rust-toolchain.toml",
        "mobile/src-tauri/Cargo.toml",
      ]) {
        writeFileSync(join(copy, file), "changed");
        expect(inputsHash(copy), file).not.toBe(inputsHash());
        writeFileSync(join(copy, file), readFileSync(join(root, file)));
      }
    } finally {
      rmSync(copy, { recursive: true, force: true });
    }
    const hash = "a".repeat(64);
    const phone = renderNotices({
      product: "P",
      version: "1",
      target: "t",
      entries: [],
      inputs: hash,
    });
    expect(phone).toContain(`\n\n${INPUTS_LINE}${hash}\n\n`);
    expect(`${INPUTS_LINE}${hash}`.length).toBeLessThanOrEqual(80);
    expect(renderNotices({ product: "P", version: "1", target: "t", entries: [] })).not.toContain(
      INPUTS_LINE,
    );
  });

  test("an Android or iOS target writes the file of the phone app (#611)", () => {
    for (const target of [...PHONE_TARGETS, "x86_64-linux-android", "aarch64-apple-ios-sim"]) {
      expect(isPhoneTarget(target), target).toBe(true);
    }
    for (const target of [
      ...RELEASE_TARGETS,
      "aarch64-unknown-linux-gnu",
      "aarch64-apple-darwin",
    ]) {
      expect(isPhoneTarget(target), target).toBe(false);
    }
    expect(APPS.phone.manifest).toBe(join("mobile", "src-tauri", "Cargo.toml"));
    expect(APPS.phone.out).toBe(PHONE_OUT);
    expect(APPS.phone.targets).toBe(PHONE_TARGETS);
    expect(APPS.desktop.targets).toBe(RELEASE_TARGETS);
    // The phone crate is its own workspace: its file has a lock file of its own.
    const manifest = readFileSync(join(root, APPS.phone.manifest), "utf8");
    expect(manifest).toMatch(/^\[workspace\]$/m);
    expect(readFileSync(join(root, "mobile", "src-tauri", "Cargo.lock"), "utf8")).toContain(
      'name = "aichatrooms-phone"',
    );
    // The overlay of the phone builds gives PHONE_OUT to Tauri.
    const overlay = JSON.parse(
      readFileSync(join(root, "mobile", "src-tauri", "tauri.notices.conf.json"), "utf8"),
    );
    expect(
      Object.keys(overlay.bundle.resources).map((path) => join("mobile", "src-tauri", path)),
    ).toEqual([PHONE_OUT]);
  });

  test("the crates of the other workspace of the repository are the app itself (#611)", () => {
    const shared = crate("shared", "0.1.0", "MIT", {}, { id: "path+shared@0.1.0" });
    const other = crate("other", "1.0.0", "MIT");
    const metadata = metadataOf([shared, other]);
    const output = "app v1.0.0\nshared v0.1.0 (/repo/shared)\nother v1.0.0";
    expect(cratesOf(output, metadata).map((c) => c.name)).toEqual(["other", "shared"]);
    expect(cratesOf(output, metadata, ["path+shared@0.1.0"]).map((c) => c.name)).toEqual(["other"]);
  });

  test("the phone file names the phone app in its first line, in lines of 80 characters", () => {
    const text = renderNotices({
      product: "AI Chatrooms phone app",
      version: "1.0.0",
      target: "aarch64-linux-android",
      entries: [],
    });
    expect(text.split("\n")[0]).toBe(
      `${FIRST_LINE}AI Chatrooms phone app 1.0.0 (Rust target aarch64-linux-android)`,
    );
    const intro = text.split("\n\n")[1];
    expect(intro.startsWith("AI Chatrooms phone app contains code of the projects below.")).toBe(
      true,
    );
    for (const line of intro.split("\n")) expect(line.length).toBeLessThanOrEqual(80);
    expect(intro.replace(/\n/g, " ")).toContain(
      "A licence file in a subfolder of a package is under its path in the package.",
    );
  });

  test("a package that waits for the owner is also a warning of GitHub Actions", () => {
    const waiting = ["crate mpl 1.0.0: MPL-2.0"];
    const plain = ownerLines(waiting, {});
    expect(plain).toEqual([
      "third-party-notices: WAITS FOR THE OWNER (scripts/notices/allow.json, waitForOwner): crate mpl 1.0.0: MPL-2.0",
    ]);
    expect(ownerLines(waiting, { GITHUB_ACTIONS: "false" })).toEqual(plain);
    expect(ownerLines(waiting, { GITHUB_ACTIONS: "true" })).toEqual([
      ...plain,
      "::warning title=Third-party notices::WAITS FOR THE OWNER (scripts/notices/allow.json, waitForOwner): crate mpl 1.0.0: MPL-2.0",
    ]);
  });

  test("the check of the paths of the machine", () => {
    expect(pathInText("text of /work/tree/x", ["/work/tree/", "/home/me"])).toBe("/work/tree");
    expect(pathInText("text of C:\\work\\x", ["C:\\work\\"])).toBe("C:\\work");
    expect(pathInText("no path", ["/work/tree", "/home/me"])).toBeUndefined();
    expect(pathInText("a / b", ["/"])).toBeUndefined();
  });

  test("the host and the version of rustc", () => {
    expect(rustcInfo("rustc 1.2.3\nhost: x-host\nrelease: 1.2.3\n")).toEqual({
      host: "x-host",
      release: "1.2.3",
    });
    expect(() => rustcInfo("rustc 1.2.3\n")).toThrow(/names no host or no release/);
  });

  test("an MPL-2.0 entry tells where its source is; the standard library has its entry", () => {
    const mpl = crate(
      "mpl",
      "0.2.0",
      "MPL-2.0",
      { LICENSE: "Mozilla Public License Version 2.0" },
      {
        repository: "https://example.com/mpl",
      },
    );
    const allow = { allowed: ["MIT OR Apache-2.0"], waitForOwner: [{ expression: "MPL-2.0" }] };
    const packages = [
      ...cratesOf("mpl v0.2.0", metadataOf([mpl])),
      rustStdEntry("1.2.3", STANDARD),
    ];
    const { entries, problems } = checkPackages(packages, allow, STANDARD);
    expect(problems).toEqual([]);
    const text = renderNotices({ product: "P", version: "1", target: "t", entries });
    expect(text).toContain(
      "\nmpl 0.2.0\n  Licence: MPL-2.0\n  Source: https://example.com/mpl\n          https://crates.io/crates/mpl/0.2.0\n  Texts: 1\n",
    );
    expect(text).toContain("The Rust standard library in the program: 1\n");
    expect(text).toContain("\nRust standard library 1.2.3\n  Licence: MIT OR Apache-2.0\n");
    expect(text).toContain("share/doc/rust/COPYRIGHT-library.html");
    expect(text).toContain("https://github.com/rust-lang/rust/tree/1.2.3/library.");
    expect(text).toContain(
      "Used by: toolchain Rust standard library 1.2.3\n\nThe standard MIT text.",
    );
    expect(() => rustStdEntry("1.2.3", {})).toThrow(/no standard text for MIT/);
  });
});

describe("the data of the repository: subfolders and copied code", () => {
  const data = join(root, "scripts", "notices");

  test("each skip rule names a package and a folder, and gives its reason", () => {
    const skip = JSON.parse(readFileSync(join(data, "skip.json"), "utf8"));
    for (const rule of skip.folders) {
      expect(["crate", "npm"]).toContain(rule.kind);
      for (const key of ["name", "version", "folder", "reason"]) {
        expect(typeof rule[key]).toBe("string");
        expect(rule[key]).not.toBe("");
      }
    }
  });

  test("the notice of the module preload polyfill is the licence of Vite", () => {
    const vendored = JSON.parse(readFileSync(join(data, "vendored.json"), "utf8"));
    const vite = vendoredOf(root, vendored.files).find((f) => f.name.includes("Vite"));
    expect(vite?.license).toBe("MIT");
    const licence = cleanText(
      readFileSync(join(root, "node_modules", "vite", "LICENSE.md"), "utf8"),
    );
    expect(licence).toContain(vite.files[0].text);
    expect(vite.files[0].text).toMatch(/^MIT License\n\nCopyright \(c\) .*Vite contributors/);
  });
});

describe("review round 2", () => {
  /** The problems of one MIT crate with the text `text` in a subfolder. */
  function problemsOf(text, options = {}) {
    const pkg = crate("one", "1.0.0", "MIT", { LICENSE: MIT_FILE, "sub/LICENSE": text });
    return checkPackages(
      cratesOf("one v1.0.0", metadataOf([pkg])),
      allowOf("MIT", "Apache-2.0"),
      STANDARD,
      options,
    ).problems;
  }

  test("the invented texts of the review each fail the run", () => {
    const texts = [
      "GNU GENERAL PUBLIC LICENSE Version 3, 29 June 2007",
      "GNU LESSER GENERAL PUBLIC LICENSE Version 2.1",
      "SPDX-License-Identifier: GPL-2.0-or-later",
      "This code is licensed under the GPLv3.",
      "Eclipse Public License - v 2.0",
      "COMMON DEVELOPMENT AND DISTRIBUTION LICENSE (CDDL) Version 1.0",
      "EUROPEAN UNION PUBLIC LICENCE v. 1.2",
      'Open Software License ("OSL") v. 3.0',
      "Attribution-ShareAlike 4.0 International",
      "Creative Commons Attribution-ShareAlike 4.0 International Public License",
      'Academic Free License ("AFL") v. 2.1',
      "GNU Free Documentation License Version 1.3, 3 November 2008",
      `${MIT_BODY}\n\nEclipse Public License - v 2.0`,
      // A known text and a long text of a licence that the marks do not find.
      `${MIT_BODY}\n\n${"Our own terms of use. ".repeat(200)}`,
      "Our own terms of use.",
    ];
    for (const text of texts) {
      expect(problemsOf(text), text.slice(0, 60)).not.toEqual([]);
    }
    // The control: the known text alone passes.
    expect(problemsOf(MIT_BODY)).toEqual([]);
  });

  test("the IDs of the SPDX-License-Identifier lines; a text with two licences has both", () => {
    expect(classifyText("// SPDX-License-Identifier: MIT OR Apache-2.0\n")).toEqual([
      "MIT",
      "Apache-2.0",
    ]);
    // The short form also gives the name of the family.
    expect(classifyText("/* SPDX-License-Identifier: GPL-2.0-or-later */")).toEqual([
      "GPL-2.0-or-later",
      "GPL",
    ]);
    expect(classifyText(`${MIT_BODY}\nEclipse Public License - v 2.0`)).toEqual(["MIT", "EPL"]);
    expect(classifyText("licensed under the LGPL v2.1 or the AGPLv3")).toEqual(["GPL"]);
    expect(longerThanKnown(MIT_BODY, ["MIT"])).toBe(false);
    expect(longerThanKnown(`${MIT_BODY} ${"x ".repeat(2000)}`, ["MIT"])).toBe(true);
    expect(longerThanKnown("x ".repeat(5000), ["GPL"])).toBe(false);
  });

  test("an entry of accept.json lets a reviewed text pass, with its licence checked", () => {
    const entry = {
      kind: "crate",
      name: "one",
      version: "1.0.0",
      path: "sub/LICENSE",
      reason: "t",
    };
    expect(problemsOf("Our own terms of use.", { accept: [{ ...entry, licence: "MIT" }] })).toEqual(
      [],
    );
    expect(
      problemsOf("Our own terms of use.", { accept: [{ ...entry, licence: "EPL-2.0" }] }),
    ).toEqual([
      "crate one 1.0.0 has the licence EPL-2.0 in sub/LICENSE; its package data does not name it, and the allow list scripts/notices/allow.json does not have it by itself",
    ]);
    // An entry does not hide a licence that the script finds.
    expect(
      problemsOf(GPL_BODY, { accept: [{ ...entry, licence: "MIT" }] }).some((p) =>
        p.includes("the text sub/LICENSE has the licence GPL, which its entry"),
      ),
    ).toBe(true);
    // An entry of another version does not count.
    expect(
      problemsOf("Our own terms of use.", {
        accept: [{ ...entry, version: "2.0.0", licence: "MIT" }],
      }),
    ).not.toEqual([]);
  });

  test("a warning is also a ::warning:: line in GitHub Actions", () => {
    expect(warningLines(["look at this"], {})).toEqual(["third-party-notices: look at this"]);
    expect(warningLines(["look at this"], { GITHUB_ACTIONS: "true" })).toEqual([
      "third-party-notices: look at this",
      "::warning title=Third-party notices::look at this",
    ]);
  });

  test("the files NOTICES and THIRD-PARTY-NOTICES are licence files", () => {
    for (const name of [
      "NOTICES",
      "NOTICES.md",
      "THIRD-PARTY-NOTICES.txt",
      "THIRDPARTYNOTICES",
      "ThirdPartyNotices.txt",
      "third_party_notices",
      "THIRD-PARTY",
    ]) {
      expect(isLicenceName(name), name).toBe(true);
    }
    expect(isLicenceName("notices.rs")).toBe(false);
    expect(isLicenceName("third_party.rs")).toBe(false);
    expect(isLicenceName("NOTICEBOARD")).toBe(false);
  });

  test("the entries of each target have the Rust standard library", () => {
    npmPackage(tree, { name: "the-app", dependencies: { ui: "1" } });
    npmPackage(join(tree, "node_modules", "ui"), { name: "ui", version: "1.0.0", license: "MIT" });
    write(join(tree, "src", "qr.ts"), "// code");
    write(join(tree, "notices", "qr.txt"), "QR notice");
    const shared = sharedEntries({
      projectRoot: tree,
      release: "1.2.3",
      standardTexts: STANDARD,
      vendored: [
        {
          name: "qr-lib",
          license: "MIT",
          source: "src/qr.ts",
          origin: "https://example.com",
          notice: "notices/qr.txt",
          use: "A use.",
        },
      ],
    });
    expect(shared.map((e) => `${e.kind} ${e.name} ${e.version}`)).toEqual([
      "toolchain Rust standard library 1.2.3",
      "npm ui 1.0.0",
      "vendored qr-lib ",
    ]);
  });

  test("the bounds of the walk and of the file", () => {
    const pkg = crate("big", "1.0.0", "MIT", {
      LICENSE: MIT_FILE,
      "a/b/c/LICENSE": MIT_BODY,
      "x/LICENSE": "y".repeat(2000),
    });
    const folder = join(tree, "registry", "big-1.0.0");
    expect(() => licenceFiles(folder, undefined, [], { ...LIMITS, depth: 2 })).toThrow(
      "the folder a/b/c is deeper than 2 folders",
    );
    expect(() => licenceFiles(folder, undefined, [], { ...LIMITS, entries: 3 })).toThrow(
      "the package has more than 3 files and folders",
    );
    expect(() => licenceFiles(folder, undefined, [], { ...LIMITS, textBytes: 1000 })).toThrow(
      "the licence file x/LICENSE has 2000 bytes, over 1000",
    );
    expect(licenceFiles(folder).length).toBe(3);
    // checkPackages names the package.
    expect(() =>
      checkPackages(cratesOf("big v1.0.0", metadataOf([pkg])), allowOf("MIT"), STANDARD, {
        limits: { ...LIMITS, textBytes: 1000 },
      }),
    ).toThrow("crate big 1.0.0: the licence file x/LICENSE has 2000 bytes, over 1000");
    expect(sizeProblem("é".repeat(6), 12)).toBeUndefined();
    expect(sizeProblem("é".repeat(7), 12)).toBe(
      "the notices file has 14 bytes, over the bound of 12 (LIMITS.outputBytes)",
    );
  });

  test("the bound of the file is far below the limit of the command of the app", () => {
    const app = readFileSync(join(root, "src-tauri", "src", "commands", "app.rs"), "utf8");
    const match = /const NOTICES_LIMIT: u64 = (\d+) \* 1024 \* 1024;/.exec(app);
    expect(match).not.toBeNull();
    expect(LIMITS.outputBytes * 4).toBeLessThanOrEqual(Number(match[1]) * 1024 * 1024);
    expect(LIMITS.textBytes).toBeLessThanOrEqual(LIMITS.outputBytes);
  });

  test("accept.json has the fields of each entry", () => {
    const accept = JSON.parse(
      readFileSync(join(root, "scripts", "notices", "accept.json"), "utf8"),
    );
    for (const entry of accept.texts) {
      expect(["crate", "npm"]).toContain(entry.kind);
      for (const key of ["name", "version", "path", "licence", "reason"]) {
        expect(typeof entry[key]).toBe("string");
        expect(entry[key]).not.toBe("");
      }
    }
  });
});

describe("the texts at the top of a package (#607)", () => {
  /** The problems and the notes of one crate with `files` at its top. */
  function resultOf(license, files, accept = []) {
    // Each call starts with a new folder of the crate.
    rmSync(join(tree, "registry", "top-1.0.0"), { recursive: true, force: true });
    const pkg = crate("top", "1.0.0", license, files);
    return checkPackages(
      cratesOf("top v1.0.0", metadataOf([pkg])),
      allowOf(license, "MIT", "BSD-3-Clause"),
      STANDARD,
      { accept },
    );
  }
  const entry = { kind: "crate", name: "top", version: "1.0.0", reason: "test" };

  test("a text that fits the licence of the package data passes", () => {
    expect(resultOf("MIT", { LICENSE: MIT_FILE }).problems).toEqual([]);
    // A family ID counts as named by a licence of the family.
    expect(
      resultOf("GPL-3.0-only", { COPYING: "GNU GENERAL PUBLIC LICENSE Version 3" }).problems,
    ).toEqual([]);
  });

  test("an unknown text, or a licence that the package data does not name, fails", () => {
    expect(resultOf("MIT", { COPYRIGHT: "Our own terms." }).problems).toEqual([
      "crate top 1.0.0: the script does not know the licence of the text COPYRIGHT. Review the text, and add an entry to scripts/notices/accept.json",
    ]);
    // BSD-3-Clause is on the allow list, but the package data names only MIT.
    const bsd =
      "Redistribution and use in source and binary forms, with or without modification. Neither the name of the author";
    expect(resultOf("MIT", { LICENSE: MIT_FILE, "LICENSE-BSD3": bsd }).problems).toEqual([
      'crate top 1.0.0: the text LICENSE-BSD3 has the licence BSD-3-Clause, which the package data ("MIT") does not name. Review the text, and add an entry to scripts/notices/accept.json',
    ]);
  });

  test("an entry of accept.json: the licence of the package data, mentions and notInProgram", () => {
    expect(
      resultOf("MIT", { COPYRIGHT: "Our own terms." }, [
        { ...entry, path: "COPYRIGHT", licence: "MIT" },
      ]).problems,
    ).toEqual([]);
    // An entry can name a licence that the package data does not name; that
    // licence must then be on the allow list by itself.
    expect(
      resultOf("MIT", { COPYRIGHT: "Our own terms." }, [
        { ...entry, path: "COPYRIGHT", licence: "MIT AND BSD-3-Clause" },
      ]).problems,
    ).toEqual([]);
    expect(
      resultOf("MIT", { COPYRIGHT: "Our own terms." }, [
        { ...entry, path: "COPYRIGHT", licence: "EPL-2.0" },
      ]).problems,
    ).toEqual([
      "crate top 1.0.0 has the licence EPL-2.0 in COPYRIGHT; its package data does not name it, and the allow list scripts/notices/allow.json does not have it by itself",
    ]);
    // The entry must name each licence that the script finds.
    expect(
      resultOf("MIT", { COPYRIGHT: GPL_BODY }, [{ ...entry, path: "COPYRIGHT", licence: "MIT" }])
        .problems,
    ).toEqual([
      "crate top 1.0.0: the text COPYRIGHT has the licence GPL, which its entry of scripts/notices/accept.json does not name",
    ]);
    // A header that names the LGPL of a C library.
    const header = `MIT, see LICENSE. Programs that link the C libraries may be subject to the GNU LGPL.`;
    expect(resultOf("MIT", { COPYRIGHT: header }).problems).toHaveLength(1);
    expect(
      resultOf("MIT", { COPYRIGHT: header }, [
        { ...entry, path: "COPYRIGHT", licence: "MIT", mentions: ["GPL"] },
      ]).problems,
    ).toEqual([]);
    // A text that covers no code of the program: no check, and a note on each run.
    const apsl =
      "This project contains documentation adapted under the APPLE PUBLIC SOURCE LICENSE Version 2.0";
    const accepted = resultOf("MIT", { LICENSE: MIT_FILE, THIRD_PARTY: apsl }, [
      { ...entry, path: "THIRD_PARTY", licence: "APSL-2.0", notInProgram: true },
    ]);
    expect(accepted.problems).toEqual([]);
    expect(accepted.notes).toEqual([
      "crate top 1.0.0: the text THIRD_PARTY has the licence APSL-2.0, which covers no code of the program (scripts/notices/accept.json): test",
    ]);
    // notInProgram does not hide a licence that the entry does not name.
    expect(
      resultOf("MIT", { LICENSE: MIT_FILE, THIRD_PARTY: `${apsl}\n${GPL_BODY}` }, [
        { ...entry, path: "THIRD_PARTY", licence: "APSL-2.0", notInProgram: true },
      ]).problems,
    ).toEqual([
      "crate top 1.0.0: the text THIRD_PARTY has the licence GPL, which its entry of scripts/notices/accept.json does not name",
    ]);
  });

  test("the forms of the known texts", () => {
    const zeroBsd =
      "Permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted.";
    expect(classifyText(zeroBsd)).toEqual(["0BSD"]);
    expect(classifyText(`// ${ISC_BODY.replace(/ for any /, "\n// for any ")}`)).toEqual(["ISC"]);
    expect(
      classifyText(
        "Permission is hereby granted, free of charge, to any person obtaining a copy of this software, to deal in the Software without restriction.",
      ),
    ).toEqual(["MIT-0"]);
    expect(
      classifyText(
        "UNICODE LICENSE V3\n\nPermission is hereby granted, free of charge, to any person obtaining a copy",
      ),
    ).toEqual(["Unicode-3.0"]);
    expect(
      classifyText(
        `${APACHE_BODY}\n---- LLVM Exceptions to the Apache 2.0 License ----\nIn addition, if you combine or link compiled forms of this Software with software that is licensed under the GPLv2 ("Combined Software") and if a court determines that a provision conflicts with the conditions of the GPLv2, you may retain the Software.`,
      ),
    ).toEqual(["Apache-2.0"]);
    expect(
      classifyText(
        'Mozilla Public License Version 2.0\n1.12. "Secondary License" means either the GNU General Public License, Version 2.0, the GNU Lesser General Public License, Version 2.1, the GNU Affero General Public License, Version 3.0, or any later versions of those licenses.',
      ),
    ).toEqual(["MPL-2.0"]);
    expect(
      classifyText(
        "SPDXVersion: SPDX-2.1\nDataLicense: CC0-1.0\nPackageLicenseDeclared: Apache-2.0\nPackageLicenseDeclared: MIT\n",
      ),
    ).toEqual(["Apache-2.0", "MIT"]);
    expect(classifyText("MIT OR Apache-2.0")).toEqual(["MIT", "Apache-2.0"]);
    expect(classifyText("Some words")).toEqual([]);
    expect(classifyText("APPLE PUBLIC SOURCE LICENSE Version 2.0")).toEqual(["APSL"]);
    expect(classifyText("Boost Software License - Version 1.0 - August 17th, 2003")).toEqual([
      "BSL-1.0",
    ]);
    expect(
      classifyText("This is free and unencumbered software released into the public domain."),
    ).toEqual(["Unlicense"]);
  });

  test("accept.json: each entry has its reason; the entry of security-framework", () => {
    const accept = JSON.parse(
      readFileSync(join(root, "scripts", "notices", "accept.json"), "utf8"),
    );
    const keys = accept.texts.map((e) => `${e.name} ${e.version} ${e.path}`);
    expect(keys).toEqual([...keys].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0)));
    const apple = accept.texts.find((e) => e.name === "security-framework");
    expect(apple).toMatchObject({ path: "THIRD_PARTY", licence: "APSL-2.0", notInProgram: true });
    expect(apple.reason).toContain("documentation adapted from Apple Inc.'s Security Framework");
  });
});
