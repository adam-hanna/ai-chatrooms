// @vitest-environment node
// The tests of scripts/third-party-notices.mjs (#605) with a small invented
// tree: a package.json with node_modules, the output of `cargo tree` and the
// JSON of `cargo metadata`. No test runs cargo or reads the real
// node_modules, but the last test, which checks the data files of the
// repository.

import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import {
  authorName,
  checkNoticesFile,
  checkPackages,
  cleanText,
  cratesOf,
  FIRST_LINE,
  licenceIds,
  normalizeExpression,
  npmPackagesOf,
  renderNotices,
  vendoredOf,
} from "./third-party-notices.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const MIT_FILE = "MIT License\n\nCopyright (c) Someone\n\nPermission is hereby granted.";
const STANDARD = { MIT: "The standard MIT text.", "Apache-2.0": "The standard Apache text." };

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
    const pkg = crate("strict", "1.0.0", "GPL-3.0-only", { COPYING: "GPL text" });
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
        NOTICE: "   \n",
      },
      { license_file: "docs/OWN-TERMS" },
    );
    const { entries } = checkPackages(
      cratesOf("files v1.0.0", metadataOf([pkg])),
      allowOf("MIT"),
      STANDARD,
    );
    expect(entries[0].texts).toEqual(["copying", MIT_FILE, "extra", "own terms"]);
  });

  test("an expression that waits for the owner passes and is named", () => {
    const pkg = crate("mpl", "1.0.0", "MPL-2.0", { LICENSE: "MPL text" });
    const allow = { allowed: [], waitForOwner: [{ expression: "MPL-2.0" }] };
    const result = checkPackages(cratesOf("mpl v1.0.0", metadataOf([pkg])), allow, STANDARD);
    expect(result.problems).toEqual([]);
    expect(result.waiting).toEqual(["crate mpl 1.0.0: MPL-2.0"]);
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
    expect(text).toContain("Files of other projects in the source of the app: 1\n");
    expect(text.indexOf("\na-crate 0.1.0\n")).toBeLessThan(text.indexOf("\nb-crate 1.0.0\n"));
    expect(text.indexOf("\nb-crate 1.0.0\n")).toBeLessThan(text.indexOf("\nc-crate 2.0.0\n"));
    // The three packages with the MIT file share text 1.
    expect(text.split("Permission is hereby granted.").length - 1).toBe(1);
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
