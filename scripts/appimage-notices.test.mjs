// @vitest-environment node
// The tests of scripts/appimage-notices.mjs (#607) with an invented list of
// packages, invented copyright files (DEP-5 and free text) and an invented
// AppDir. No test runs dpkg: only the release workflow proves the real list.

import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import {
  addSystemSection,
  checkNoSystemNotices,
  checkSystemNotices,
  checkSystemPackages,
  followLinks,
  isElf,
  licenceParts,
  packageName,
  packagesOfFiles,
  parseCopyright,
  parseDpkgQuery,
  parseDpkgSearch,
  REQUIRED_LIBRARIES,
  renderSystemSection,
  SYSTEM_TITLE,
  sourceUrl,
  systemFilesOf,
  textSha256,
} from "./appimage-notices.mjs";
import { FIRST_LINE } from "./third-party-notices.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));

const DEP5 = `Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: gtk+
Source: https://www.gtk.org/

Files: *
Copyright: 1995-2020 The GTK Authors
License: LGPL-2+

Files: tests/*
 build/*
Copyright: 2001 Someone
License: GPL-2+

Files: gdk/foo.c
Copyright: 2010 Other
License: LGPL-2+ or MPL-1.1

License: LGPL-2+
 This library is free software; you can redistribute it and/or
 modify it under the terms of the GNU Library General Public License.

License: GPL-2+
 This program is free software.
`;

const FREE = `This package was debianized by someone.

Copyright: 2008 The WebKit Authors
License: the library is under the LGPL 2.1, see /usr/share/common-licenses/LGPL-2.1.
`;

const DBUS = `Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/

Files: *
Copyright: 2002-2008 Red Hat
License: AFL-2.1 or GPL-2+
`;

function pkg(name, copyright, libraries = [`usr/lib/${name}.so.0`]) {
  return {
    package: name,
    version: "1.0-1",
    source: `${name}-src`,
    sourceVersion: "1.0-1",
    libraries,
    copyright,
  };
}

describe("the output of dpkg", () => {
  test("dpkg -S: the packages of each path; a diversion line does not count", () => {
    const found = parseDpkgSearch(
      [
        "libgtk-3-0:amd64: /usr/lib/x86_64-linux-gnu/libgtk-3.so.0",
        "libc6:amd64, libc6:i386: /usr/share/doc/libc6/copyright",
        "diversion by foo from: /usr/lib/x",
        "",
      ].join("\n"),
    );
    expect([...found]).toEqual([
      ["/usr/lib/x86_64-linux-gnu/libgtk-3.so.0", ["libgtk-3-0:amd64"]],
      ["/usr/share/doc/libc6/copyright", ["libc6:amd64", "libc6:i386"]],
    ]);
    expect(packageName("libgtk-3-0:amd64")).toBe("libgtk-3-0");
    expect(packageName("libgtk-3-common")).toBe("libgtk-3-common");
  });

  test("dpkg-query: the source has the name and the version of the package, or its own", () => {
    expect(parseDpkgQuery("libfoo1\t1.2-3\t")).toEqual({
      package: "libfoo1",
      version: "1.2-3",
      source: "libfoo1",
      sourceVersion: "1.2-3",
    });
    expect(parseDpkgQuery("libgtk-3-0\t3.24.33-1ubuntu2\tgtk+3.0").source).toBe("gtk+3.0");
    expect(parseDpkgQuery("libgtk-3-0\t3.24.33-1ubuntu2\tgtk+3.0").sourceVersion).toBe(
      "3.24.33-1ubuntu2",
    );
    expect(parseDpkgQuery("libx1\t2:1.0-1build1\tlibx (2:1.0-1)")).toMatchObject({
      source: "libx",
      sourceVersion: "2:1.0-1",
    });
    expect(sourceUrl("gtk+3.0", "3.24.33-1ubuntu2")).toBe(
      "https://launchpad.net/ubuntu/+source/gtk+3.0/3.24.33-1ubuntu2",
    );
  });

  test("a link of a -dev package counts for the package of its target", () => {
    const matches = parseDpkgSearch(
      [
        "libglib2.0-dev:amd64: /usr/lib/x86_64-linux-gnu/libgio-2.0.so",
        "libglib2.0-0:amd64: /usr/lib/x86_64-linux-gnu/libgio-2.0.so.0",
      ].join("\n"),
    );
    const links = new Map([
      [
        "/usr/lib/x86_64-linux-gnu/libgio-2.0.so",
        "/usr/lib/x86_64-linux-gnu/libgio-2.0.so.0.7200.4",
      ],
    ]);
    const targets = parseDpkgSearch(
      "libglib2.0-0:amd64: /usr/lib/x86_64-linux-gnu/libgio-2.0.so.0.7200.4",
    );
    const followed = followLinks(matches, links, targets);
    expect(followed.get("/usr/lib/x86_64-linux-gnu/libgio-2.0.so")).toEqual(["libglib2.0-0:amd64"]);
    expect([...packagesOfFiles(["usr/lib/libgio-2.0.so"], followed).packages.keys()]).toEqual([
      "libglib2.0-0:amd64",
    ]);
    // A target with no package keeps the packages of the link.
    expect(
      followLinks(matches, links, new Map()).get("/usr/lib/x86_64-linux-gnu/libgio-2.0.so"),
    ).toEqual(["libglib2.0-dev:amd64"]);
  });

  test("the package of each file: one package, no package, more than one", () => {
    const search = parseDpkgSearch(
      [
        "libgtk-3-0:amd64: /usr/lib/x86_64-linux-gnu/libgtk-3.so.0",
        "libgtk-3-0:amd64: /usr/lib/x86_64-linux-gnu/libgtk-3.so.0.2404.29",
        "libgtk-3-0:i386: /usr/lib/i386-linux-gnu/libgtk-3.so.0",
        "liba1: /usr/lib/x86_64-linux-gnu/libtwice.so.1",
        "libb1: /usr/lib/other/libtwice.so.1",
      ].join("\n"),
    );
    const result = packagesOfFiles(
      ["usr/lib/libgtk-3.so.0", "usr/lib/libnone.so.1", "usr/lib/libtwice.so.1"],
      search,
    );
    expect([...result.packages]).toEqual([["libgtk-3-0:amd64", ["usr/lib/libgtk-3.so.0"]]]);
    expect(result.problems).toEqual([
      "the AppImage file usr/lib/libnone.so.1 comes from no package of the build machine (dpkg -S)",
      "the AppImage file usr/lib/libtwice.so.1 comes from more than one package: liba1, libb1",
    ]);
  });
});

describe("the copyright files", () => {
  test("DEP-5: the License field of each Files paragraph; a License paragraph does not count", () => {
    const parsed = parseCopyright(DEP5);
    expect(parsed.format).toBe("dep5");
    expect(parsed.licences).toEqual(["GPL-2+", "LGPL-2+", "LGPL-2+ or MPL-1.1"]);
    expect(parsed.files["GPL-2+"]).toEqual(["tests/*", "build/*"]);
  });

  test("a free text has no licence that the script reads", () => {
    expect(parseCopyright(FREE)).toEqual({ format: "free", licences: [], files: {} });
  });
});

describe("the check of the packages", () => {
  const data = {
    allowedLicences: ["AFL-2.1", "LGPL-2+", "LGPL-2.1"],
    packages: [
      {
        package: "libgtk-3-0",
        licences: ["GPL-2+", "LGPL-2+", "LGPL-2+ or MPL-1.1"],
        choices: { "LGPL-2+ or MPL-1.1": "LGPL-2+" },
        notShipped: { "GPL-2+": "only the tests and the build scripts" },
        reason: "test",
      },
      {
        package: "libwebkit",
        licences: ["LGPL-2.1"],
        textSha256: textSha256(FREE),
        reason: "test",
      },
      {
        package: "libdbus-1-3",
        licences: ["AFL-2.1 or GPL-2+"],
        choices: { "AFL-2.1 or GPL-2+": "AFL-2.1" },
        reason: "test",
      },
    ],
  };

  test("reviewed packages pass: DEP-5, free text, a choice and a licence that does not ship", () => {
    const result = checkSystemPackages(
      [pkg("libwebkit", FREE), pkg("libgtk-3-0", DEP5), pkg("libdbus-1-3", DBUS)],
      data,
    );
    expect(result.problems).toEqual([]);
    expect(result.entries.map((e) => [e.package, e.licences])).toEqual([
      ["libdbus-1-3", ['AFL-2.1 (the choice of "AFL-2.1 or GPL-2+")']],
      ["libgtk-3-0", ["LGPL-2+", 'LGPL-2+ (the choice of "LGPL-2+ or MPL-1.1")']],
      ["libwebkit", ["LGPL-2.1"]],
    ]);
    expect(result.notes).toEqual([
      "libgtk-3-0 1.0-1: the licence GPL-2+ covers only files that the AppImage does not hold: only the tests and the build scripts",
    ]);
    expect(result.report).toContain("  licence GPL-2+: tests/* build/*");
  });

  test("a joined licence of Debian: each part is checked, and a part with alternatives needs a choice", () => {
    expect(licenceParts("LGPL-2+ and LGPL-2.1+")).toEqual(["LGPL-2+", "LGPL-2.1+"]);
    expect(licenceParts("Apache-2.0, and Expat or Unlicense, and zlib")).toEqual([
      "Apache-2.0",
      "Expat or Unlicense",
      "zlib",
    ]);
    const joined = `Format: x\n\nFiles: *\nCopyright: 1 A\nLicense: LGPL-2+ and Expat or Unlicense\n`;
    const reviewed = {
      allowedLicences: ["Expat", "LGPL-2+"],
      packages: [
        {
          package: "libj",
          licences: ["LGPL-2+ and Expat or Unlicense"],
          choices: { "Expat or Unlicense": "Expat" },
          reason: "t",
        },
      ],
    };
    const passed = checkSystemPackages([pkg("libj", joined)], reviewed);
    expect(passed.problems).toEqual([]);
    expect(passed.entries[0].licences).toEqual([
      'LGPL-2+ and Expat (the choice of "Expat or Unlicense")',
    ]);
    expect(
      checkSystemPackages([pkg("libj", joined)], { ...reviewed, allowedLicences: ["Expat"] })
        .problems,
    ).toEqual([
      'libj 1.0-1 has the licence "LGPL-2+", which is not on allowedLicences of scripts/notices/system.json',
    ]);
    const noChoice = { ...reviewed, packages: [{ ...reviewed.packages[0], choices: {} }] };
    expect(checkSystemPackages([pkg("libj", joined)], noChoice).problems).toEqual([
      'libj 1.0-1 has the licence "Expat or Unlicense": its entry must name the choice (choices)',
    ]);
  });

  test("each case that must fail the run", () => {
    const fails = (packages, reviewed = data) => checkSystemPackages(packages, reviewed).problems;
    // No entry: the run fails, and prints a proposed entry.
    const unknown = checkSystemPackages([pkg("libnew1", DEP5)], data);
    expect(unknown.problems).toEqual([
      "the package libnew1 1.0-1 has no reviewed entry in scripts/notices/system.json",
    ]);
    expect(JSON.parse(unknown.proposals[0])).toEqual({
      package: "libnew1",
      licences: ["GPL-2+", "LGPL-2+", "LGPL-2+ or MPL-1.1"],
      reason: "",
    });
    expect(JSON.parse(checkSystemPackages([pkg("libnew2", FREE)], data).proposals[0])).toEqual({
      package: "libnew2",
      licences: [],
      textSha256: textSha256(FREE),
      reason: "",
    });
    // No copyright file.
    expect(fails([pkg("libgtk-3-0", undefined)])).toEqual([
      "the package libgtk-3-0 1.0-1 has no copyright file /usr/share/doc/libgtk-3-0/copyright",
    ]);
    // A new licence in a DEP-5 file.
    expect(fails([pkg("libgtk-3-0", `${DEP5}\nFiles: x/*\nLicense: EPL-1.0\n`)])).toEqual([
      "the copyright file of libgtk-3-0 1.0-1 has other licences than its entry: new EPL-1.0, gone none",
    ]);
    // A licence that is gone from a DEP-5 file.
    const gone = DEP5.replace(
      "Files: gdk/foo.c\nCopyright: 2010 Other\nLicense: LGPL-2+ or MPL-1.1\n",
      "",
    );
    expect(fails([pkg("libgtk-3-0", gone)])).toEqual([
      "the copyright file of libgtk-3-0 1.0-1 has other licences than its entry: new none, gone LGPL-2+ or MPL-1.1",
    ]);
    // A changed free text.
    expect(fails([pkg("libwebkit", `${FREE}\nmore`)])[0]).toMatch(/is in free text and changed/);
    // A licence of the form "A or B" with no choice.
    const noChoice = {
      ...data,
      packages: [{ package: "libdbus-1-3", licences: ["AFL-2.1 or GPL-2+"], reason: "t" }],
    };
    expect(fails([pkg("libdbus-1-3", DBUS)], noChoice)).toEqual([
      'libdbus-1-3 1.0-1 has the licence "AFL-2.1 or GPL-2+": its entry must name the choice (choices)',
    ]);
    // The GPL with no word of the owner.
    const gpl = { ...data, packages: [{ ...data.packages[0], notShipped: undefined }] };
    expect(fails([pkg("libgtk-3-0", DEP5)], gpl)).toEqual([
      'libgtk-3-0 1.0-1 has the licence "GPL-2+", which is not on allowedLicences of scripts/notices/system.json; a GPL licence needs the word of the owner',
    ]);
    // A licence that is not on the list.
    const other = { ...data, allowedLicences: ["LGPL-2+"] };
    expect(fails([pkg("libwebkit", FREE)], other)).toEqual([
      'libwebkit 1.0-1 has the licence "LGPL-2.1", which is not on allowedLicences of scripts/notices/system.json',
    ]);
  });
});

describe("the text of the AppImage", () => {
  const base = `${FIRST_LINE}AI Chatrooms 1.0.0 (Rust target x)\n\nIntro.\n\nRust crates in the program: 1\nnpm packages in the user interface: 1\n\n== Rust crates in the program ==\n\na 1.0\n  Texts: 1\n`;
  const libraries = (names) => names.map((name) => `usr/lib/${name}`);
  function sample() {
    const { entries } = checkSystemPackages(
      [
        pkg(
          "libwebkit2gtk-4.1-0",
          FREE,
          libraries(["libwebkit2gtk-4.1.so.0", "libjavascriptcoregtk-4.1.so.0"]),
        ),
        pkg("libgtk-3-0", DEP5, libraries(["libgtk-3.so.0", "libgdk-3.so.0"])),
        pkg("libglib2.0-0", FREE, libraries(["libglib-2.0.so.0"])),
      ],
      {
        allowedLicences: ["LGPL-2+", "LGPL-2.1"],
        packages: [
          {
            package: "libwebkit2gtk-4.1-0",
            licences: ["LGPL-2.1"],
            textSha256: textSha256(FREE),
            reason: "t",
          },
          {
            package: "libglib2.0-0",
            licences: ["LGPL-2.1"],
            textSha256: textSha256(FREE),
            reason: "t",
          },
          {
            package: "libgtk-3-0",
            licences: ["GPL-2+", "LGPL-2+", "LGPL-2+ or MPL-1.1"],
            choices: { "LGPL-2+ or MPL-1.1": "LGPL-2+" },
            notShipped: { "GPL-2+": "t" },
            reason: "t",
          },
        ],
      },
    );
    return addSystemSection(
      base,
      renderSystemSection(entries, "Ubuntu 22.04.5 LTS"),
      entries.length,
    );
  }

  test("the count in the first part, an entry for each package with its source, one copy of a text", () => {
    const text = sample();
    expect(text).toContain(
      "npm packages in the user interface: 1\nSystem libraries in the AppImage: 3\n\n== Rust crates in the program ==",
    );
    expect(text).toContain(
      '\nlibgtk-3-0 1.0-1\n  Licence: LGPL-2+; LGPL-2+ (the choice of "LGPL-2+ or MPL-1.1")\n  Libraries: usr/lib/libgtk-3.so.0, usr/lib/libgdk-3.so.0\n  Source: libgtk-3-0-src 1.0-1, https://launchpad.net/ubuntu/+source/libgtk-3-0-src/1.0-1\n  Text: S2\n',
    );
    expect(text).toContain("(Ubuntu 22.04.5 LTS)");
    // The two packages with the same free text share it.
    expect(text.split(FREE.trim()).length - 1).toBe(1);
    expect(text).toContain("Used by: libglib2.0-0 1.0-1, libwebkit2gtk-4.1-0 1.0-1\n");
    expect(sample()).toBe(text);
  });

  test("the smoke test: the AppImage names WebKitGTK, GTK and GLib; the Debian package has no section", () => {
    const text = sample();
    expect(checkSystemNotices(text)).toBeUndefined();
    expect(checkNoSystemNotices(text)).toMatch(/has the section/);
    expect(checkNoSystemNotices(base)).toBeUndefined();
    expect(checkSystemNotices(base)).toBe(
      `the notices file of the AppImage has no section "${SYSTEM_TITLE}"`,
    );
    expect(
      checkSystemNotices(text.replace("usr/lib/libglib-2.0.so.0", "usr/lib/libother.so.0")),
    ).toBe("the notices file of the AppImage names no library of GLib");
    expect(REQUIRED_LIBRARIES.map((each) => each.name)).toEqual(["WebKitGTK", "GTK", "GLib"]);
    expect(() => addSystemSection(text, "", 1)).toThrow(/system section already/);
    expect(() => addSystemSection("Other text\n", "", 1)).toThrow(/does not start with/);
  });
});

describe("the files of the AppDir", () => {
  let appDir;
  beforeEach(() => {
    appDir = mkdtempSync(join(tmpdir(), "aichatrooms-appdir-"));
  });
  afterEach(() => {
    rmSync(appDir, { recursive: true, force: true });
  });
  const elf = Buffer.from([0x7f, 0x45, 0x4c, 0x46, 2, 1, 1, 0]);
  function put(path, bytes) {
    mkdirSync(join(appDir, path, ".."), { recursive: true });
    writeFileSync(join(appDir, path), bytes);
  }

  test("each ELF file but the program and AppRun; no data file and no symbolic link", () => {
    put("AppRun", elf);
    put("usr/bin/ai-chatrooms", elf);
    put("usr/lib/libgtk-3.so.0", elf);
    put("usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitNetworkProcess", elf);
    put("usr/lib/AI Chatrooms/THIRD-PARTY-NOTICES.txt", "text");
    put("usr/share/glib-2.0/schemas/gschemas.compiled", "GVariant");
    put("short", Buffer.from([0x7f]));
    symlinkSync("libgtk-3.so.0", join(appDir, "usr/lib/libgtk-3.so"));
    expect(systemFilesOf(appDir, ["usr/bin/ai-chatrooms", "AppRun"])).toEqual([
      "usr/lib/libgtk-3.so.0",
      "usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitNetworkProcess",
    ]);
    expect(isElf(elf)).toBe(true);
    expect(isElf(Buffer.from("text"))).toBe(false);
  });
});

describe("the data of the repository", () => {
  test("system.json: the allowed licences are sorted; each entry has its licences and its reason", () => {
    const data = JSON.parse(readFileSync(join(root, "scripts", "notices", "system.json"), "utf8"));
    expect(data.allowedLicences).toEqual([...data.allowedLicences].sort());
    for (const entry of data.packages) {
      expect(typeof entry.package).toBe("string");
      expect(Array.isArray(entry.licences)).toBe(true);
      expect(typeof entry.reason).toBe("string");
      expect(entry.reason).not.toBe("");
    }
    // A GPL licence without an exception needs the word of the owner first.
    expect(data.allowedLicences.filter((each) => /(^|[^L])GPL/.test(each))).toEqual([]);
  });

  test("the release build adds the notices before it packs the AppImage", () => {
    const linux = readFileSync(join(root, "scripts", "release-linux.mjs"), "utf8");
    const write = linux.indexOf("writeAppImageNotices({");
    const pack = linux.indexOf('["--no-appstream", "--comp", "zstd"');
    expect(write).toBeGreaterThan(linux.indexOf("TRAY_LIBRARY))"));
    expect(pack).toBeGreaterThan(write);
  });
});
