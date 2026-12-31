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
  APP_ICON_SIZES,
  addSystemSection,
  appFiles,
  CLASSES,
  checkNoSystemNotices,
  checkSystemNotices,
  checkSystemPackages,
  checkTools,
  commonLicenceNames,
  copyleftSourcesOfNotices,
  copyleftWithoutText,
  copyrightPath,
  filesByKind,
  fileVersion,
  followLinks,
  kindOfFile,
  licenceTextsFor,
  machinePaths,
  OWNER_CLASSES,
  packageName,
  packagesOfFiles,
  parseCopyright,
  parseDpkgQuery,
  parseDpkgSearch,
  REQUIRED_LIBRARIES,
  renderSystemSection,
  SOURCE_CLASSES,
  SYSTEM_TITLE,
  sourceArchiveName,
  sourceArchiveTop,
  sourceFolder,
  sourceUrl,
  toolTexts,
} from "./appimage-notices.mjs";
import { FIRST_LINE } from "./third-party-notices.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));

const DEP5 = `Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: gtk+

Files: *
Copyright: 1995-2020 The GTK Authors
License: LGPL-2+

Files: tests/*
 build/*
Copyright: 2001 Someone
License: GPL-2+

License: LGPL-2+
 This library is free software.
`;

const FREE = `This package was debianized by someone.

License: the library is under the LGPL 2.1.
`;

/** An invented package as writeAppImageNotices gives it to the check. */
function pkg(name, extra = {}) {
  return {
    package: name,
    version: "1.0-1",
    source: `${name}-src`,
    sourceVersion: "1.0-1",
    files: [`usr/lib/${name}.so.0`],
    copyrightSha256: "aaa",
    copyrightInImage: true,
    copyrightOnMachine: true,
    ...extra,
  };
}

/** An invented entry of the reviewed list. */
function entry(name, cls, extra = {}) {
  return {
    package: name,
    class: cls,
    reviewedVersion: "1.0-1",
    copyrightSha256: "aaa",
    reason: `the reason of ${name}`,
    ...extra,
  };
}

describe("the output of dpkg", () => {
  test("the places of a file on the build machine: one rule for each folder, else none", () => {
    expect(machinePaths("usr/lib/libgtk-3.so.0")).toEqual([
      "/usr/lib/x86_64-linux-gnu/libgtk-3.so.0",
      "/lib/x86_64-linux-gnu/libgtk-3.so.0",
      "/usr/lib/libgtk-3.so.0",
      "/lib/libgtk-3.so.0",
    ]);
    expect(machinePaths("usr/lib/gio/modules/libdconfsettings.so")[0]).toBe(
      "/usr/lib/x86_64-linux-gnu/gio/modules/libdconfsettings.so",
    );
    expect(machinePaths("usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitWebProcess")).toEqual([
      "/usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitWebProcess",
      "/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitWebProcess",
    ]);
    expect(machinePaths("usr/share/glib-2.0/schemas/a.gschema.xml")).toEqual([
      "/usr/share/glib-2.0/schemas/a.gschema.xml",
    ]);
    expect(machinePaths("usr/bin/other")).toEqual([]);
    expect(machinePaths("opt/x.so")).toEqual([]);
  });

  test("only a package that holds the file at its place counts: no match by the base name", () => {
    const search = parseDpkgSearch(
      [
        "gsettings-desktop-schemas: /usr/share/glib-2.0/schemas/org.gnome.a.gschema.xml",
        "other-data: /usr/share/other/settings.ini",
        "libz1: /lib/x86_64-linux-gnu/libz.so.1",
      ].join("\n"),
    );
    const result = packagesOfFiles(
      [
        "usr/share/glib-2.0/schemas/org.gnome.a.gschema.xml",
        "usr/lib/plugin-x/settings.ini",
        "usr/lib/libz.so.1",
      ],
      search,
    );
    expect([...result.packages.keys()]).toEqual(["gsettings-desktop-schemas", "libz1"]);
    expect(result.problems).toEqual([
      "the AppImage file usr/lib/plugin-x/settings.ini comes from no package of the build machine (dpkg -S, at /usr/lib/x86_64-linux-gnu/plugin-x/settings.ini or /lib/x86_64-linux-gnu/plugin-x/settings.ini or /usr/lib/plugin-x/settings.ini or /lib/plugin-x/settings.ini), and it is not a file of the app, of a tool or of the build",
    ]);
  });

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
        "libb1: /lib/x86_64-linux-gnu/libtwice.so.1",
      ].join("\n"),
    );
    const result = packagesOfFiles(
      ["usr/lib/libgtk-3.so.0", "usr/lib/libnone.so.1", "usr/lib/libtwice.so.1"],
      search,
    );
    expect([...result.packages]).toEqual([["libgtk-3-0:amd64", ["usr/lib/libgtk-3.so.0"]]]);
    expect(result.problems).toEqual([
      "the AppImage file usr/lib/libnone.so.1 comes from no package of the build machine (dpkg -S, at /usr/lib/x86_64-linux-gnu/libnone.so.1 or /lib/x86_64-linux-gnu/libnone.so.1 or /usr/lib/libnone.so.1 or /lib/libnone.so.1), and it is not a file of the app, of a tool or of the build",
      "the AppImage file usr/lib/libtwice.so.1 comes from more than one package: liba1, libb1",
    ]);
  });
});

describe("the copyright files", () => {
  test("DEP-5: the License field of each Files paragraph, for the report", () => {
    const parsed = parseCopyright(DEP5);
    expect(parsed.format).toBe("dep5");
    expect(parsed.licences).toEqual(["GPL-2+", "LGPL-2+"]);
    expect(parsed.files["GPL-2+"]).toEqual(["tests/*", "build/*"]);
    expect(parseCopyright(FREE)).toEqual({ format: "free", licences: [], files: {} });
    expect(copyrightPath("libgtk-3-0")).toBe("usr/share/doc/libgtk-3-0/copyright");
  });
});

describe("the check of the packages", () => {
  const data = {
    packages: [
      entry("libok", "lgpl"),
      entry("libgpl", "gpl-library", { ownerAccepted: false }),
      entry("libaccepted", "gpl-library", { ownerAccepted: true }),
      entry("libunsure", "needs-owner"),
      entry("libunused", "permissive"),
    ],
  };

  test("a reviewed package passes; an owner class passes only with ownerAccepted", () => {
    const result = checkSystemPackages([pkg("libok"), pkg("libaccepted")], data);
    expect(result.failures).toEqual([]);
    expect(result.entries.map((e) => [e.package, e.class])).toEqual([
      ["libaccepted", "gpl-library"],
      ["libok", "lgpl"],
    ]);
    expect(result.report).toContain("    class lgpl: passes");
    expect(OWNER_CLASSES).toEqual(["gpl-library", "needs-owner"]);
    expect(Object.keys(CLASSES)).toEqual([
      "permissive",
      "lgpl",
      "library-not-gpl",
      "gpl-library",
      "needs-owner",
    ]);
  });

  test("each failure is collected: no entry, the owner, no copyright file", () => {
    const result = checkSystemPackages(
      [
        pkg("libnew"),
        pkg("libgpl"),
        pkg("libunsure"),
        pkg("libok", { copyrightInImage: false, copyrightOnMachine: false }),
      ],
      data,
    );
    expect(result.failures).toEqual([
      "libgpl 1.0-1 waits for the owner (class gpl-library): the reason of libgpl",
      "libnew 1.0-1 is not on the reviewed list scripts/notices/system.json: a person must read its copyright file and add an entry",
      "libok 1.0-1: no copyright file in the AppImage and none on the build machine",
      "libunsure 1.0-1 waits for the owner (class needs-owner): the reason of libunsure",
    ]);
    // The entries that pass still go into the section of a later run.
    expect(result.entries.map((e) => e.package)).toEqual(["libgpl", "libok", "libunsure"]);
    expect(
      checkSystemPackages([pkg("libok")], { packages: [entry("libok", "other")] }).failures,
    ).toEqual(['libok 1.0-1: the entry has the unknown class "other"']);
  });

  test("a new version with the same copyright file is a warning; a missing copyright file in the image is copied", () => {
    const result = checkSystemPackages(
      [pkg("libok", { version: "1.0-2", copyrightInImage: false })],
      data,
    );
    expect(result.failures).toEqual([]);
    expect(result.copies).toEqual(["libok"]);
    expect(result.warnings).toEqual([
      "libok 1.0-2: a new version with the copyright file that a person read (version 1.0-1); set reviewedVersion in scripts/notices/system.json",
      "the entry libgpl of scripts/notices/system.json has no file in this AppImage",
      "the entry libaccepted of scripts/notices/system.json has no file in this AppImage",
      "the entry libunsure of scripts/notices/system.json has no file in this AppImage",
      "the entry libunused of scripts/notices/system.json has no file in this AppImage",
    ]);
  });

  test("a changed copyright file fails: the class and the decision belong to the text that a person read", () => {
    const result = checkSystemPackages(
      [
        pkg("libok", { version: "1.0-2", copyrightSha256: "bbb" }),
        pkg("libaccepted", { copyrightSha256: "ccc" }),
      ],
      data,
    );
    expect(result.failures).toEqual([
      "libaccepted 1.0-1: the copyright file is not the one that a person read (SHA-256 ccc, reviewed aaa of version 1.0-1). Read the new copyright file, set copyrightSha256 and reviewedVersion in scripts/notices/system.json, and change the class and the reason if the licence changed; a gpl-library entry whose licence text changed needs a new word of the owner",
      "libok 1.0-2: the copyright file is not the one that a person read (SHA-256 bbb, reviewed aaa of version 1.0-1). Read the new copyright file, set copyrightSha256 and reviewedVersion in scripts/notices/system.json, and change the class and the reason if the licence changed",
    ]);
    expect(result.report).toContain("    class lgpl: COPYRIGHT FILE CHANGED");
    expect(result.warnings.filter((line) => line.includes("new version"))).toEqual([]);
  });

  test("the tools: a pinned SHA-256, a missing file; a tool outside the AppDir is not checked", () => {
    const tools = {
      tools: [
        { name: "a", path: "AppRun.wrapped", sha256: "111" },
        { name: "b", path: "AppRun" },
        { name: "c", place: "the start of the file" },
      ],
    };
    expect(checkTools(tools, (path) => ({ "AppRun.wrapped": "111", AppRun: "x" })[path])).toEqual(
      [],
    );
    expect(checkTools(tools, (path) => ({ "AppRun.wrapped": "222" })[path])).toEqual([
      "the tool file AppRun.wrapped has the SHA-256 222, not the pinned 111",
      "the tool file AppRun is not in the AppDir",
    ]);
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
  function put(path, text = "x") {
    mkdirSync(join(appDir, path, ".."), { recursive: true });
    writeFileSync(join(appDir, path), text);
  }
  const data = {
    tools: [{ path: "AppRun" }, { path: "AppRun.wrapped" }, { place: "the start of the file" }],
    buildFiles: [{ path: "usr/lib/gio/modules/giomodule.cache" }],
  };
  const options = { exec: "ai-chatrooms", productName: "AI Chatrooms", data };

  test("each file has one kind: app, tool, build, copyright or package; links do not count", () => {
    for (const path of [
      "AppRun",
      "AppRun.wrapped",
      "AI Chatrooms.desktop",
      "AI Chatrooms.png",
      "usr/bin/ai-chatrooms",
      "usr/lib/AI Chatrooms/THIRD-PARTY-NOTICES.txt",
      "usr/share/applications/AI Chatrooms.desktop",
      "usr/share/icons/hicolor/32x32/apps/ai-chatrooms.png",
      "usr/lib/gio/modules/giomodule.cache",
      "usr/share/doc/libgtk-3-0/copyright",
      "usr/lib/libgtk-3.so.0",
      "usr/lib/girepository-1.0/Gtk-3.0.typelib",
      "usr/share/glib-2.0/schemas/org.gtk.Settings.Debug.gschema.xml",
      "usr/share/icons/hicolor/32x32/apps/other.png",
      "usr/lib/AI Chatrooms/other.txt",
      "Other.desktop",
      "Other.png",
      "usr/share/applications/other.desktop",
    ]) {
      put(path);
    }
    symlinkSync("libgtk-3.so.0", join(appDir, "usr/lib/libgtk-3.so"));
    expect(filesByKind(appDir, options)).toEqual({
      app: [
        "AI Chatrooms.desktop",
        "AI Chatrooms.png",
        "usr/bin/ai-chatrooms",
        "usr/lib/AI Chatrooms/THIRD-PARTY-NOTICES.txt",
        "usr/share/applications/AI Chatrooms.desktop",
        "usr/share/icons/hicolor/32x32/apps/ai-chatrooms.png",
      ],
      tool: ["AppRun", "AppRun.wrapped"],
      build: ["usr/lib/gio/modules/giomodule.cache"],
      copyright: ["usr/share/doc/libgtk-3-0/copyright"],
      // A file that is not at an exact path of the app must have a package.
      package: [
        "Other.desktop",
        "Other.png",
        "usr/lib/AI Chatrooms/other.txt",
        "usr/lib/girepository-1.0/Gtk-3.0.typelib",
        "usr/lib/libgtk-3.so.0",
        "usr/share/applications/other.desktop",
        "usr/share/glib-2.0/schemas/org.gtk.Settings.Debug.gschema.xml",
        "usr/share/icons/hicolor/32x32/apps/other.png",
      ],
    });
    expect(kindOfFile("usr/share/doc/a/b/copyright", options)).toBe("package");
    expect(appFiles("ai-chatrooms", "AI Chatrooms")).toEqual([
      ".DirIcon",
      "AI Chatrooms.desktop",
      "AI Chatrooms.png",
      "usr/bin/ai-chatrooms",
      "usr/lib/AI Chatrooms/THIRD-PARTY-NOTICES.txt",
      "usr/share/applications/AI Chatrooms.desktop",
      "usr/share/icons/hicolor/32x32/apps/ai-chatrooms.png",
      "usr/share/icons/hicolor/128x128/apps/ai-chatrooms.png",
      "usr/share/icons/hicolor/256x256@2/apps/ai-chatrooms.png",
    ]);
  });

  test("the icon folders follow bundle.icon of tauri.conf.json", () => {
    const config = JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"));
    const pngs = config.bundle.icon.filter((icon) => icon.endsWith(".png"));
    expect(pngs).toEqual(["icons/32x32.png", "icons/128x128.png", "icons/128x128@2x.png"]);
    expect(APP_ICON_SIZES).toEqual(["32x32", "128x128", "256x256@2"]);
  });
});

describe("the licence texts of a copyright file (#619)", () => {
  test("a copyleft licence with no path in common-licenses and no full text fails by name", () => {
    expect(
      copyleftWithoutText(
        "Files: *\nLicense: LGPL-2.1\n This library is under the GNU Lesser General Public License.\n",
      ),
    ).toEqual(["GNU Lesser General Public License", "LGPL"]);
    expect(copyleftWithoutText("License: MPL-2.0\n See the Mozilla Public License.\n")).toEqual([
      "MPL",
      "Mozilla Public License",
    ]);
  });

  test("a path in common-licenses, a full text, or no copyleft licence passes", () => {
    expect(
      copyleftWithoutText("License: GPL-2+\n See /usr/share/common-licenses/GPL-2.\n"),
    ).toEqual([]);
    expect(
      copyleftWithoutText(
        "License: GPL-2\n GNU GENERAL PUBLIC LICENSE\n TERMS AND CONDITIONS FOR COPYING, DISTRIBUTION AND MODIFICATION\n",
      ),
    ).toEqual([]);
    expect(
      copyleftWithoutText("License: GPL-3\n GNU GENERAL PUBLIC LICENSE\n\n TERMS AND CONDITIONS\n"),
    ).toEqual([]);
    expect(copyleftWithoutText("Mozilla Public License Version 2.0\n\n1. Definitions\n")).toEqual(
      [],
    );
    expect(copyleftWithoutText("License: MIT\n Permission is hereby granted.\n")).toEqual([]);
    // A word that holds the letters only does not count.
    expect(copyleftWithoutText("License: Expat\n The GPLv-free EMPLOYEE text.\n")).toEqual([]);
  });

  test("the full texts of common-licenses count as full texts", () => {
    const dir = join(root, "scripts", "notices", "system-texts", "common-licenses");
    for (const name of ["GPL-2", "GPL-3", "LGPL-2", "LGPL-2.1", "LGPL-3", "MPL-2.0"]) {
      expect(copyleftWithoutText(readFileSync(join(dir, name), "utf8")), name).toEqual([]);
    }
  });
});

describe("the names of the source archive (#619)", () => {
  test("the file, its top folder and the folder of each source package", () => {
    expect(SOURCE_CLASSES).toEqual(["gpl-library", "lgpl"]);
    expect(sourceArchiveName("AI Chatrooms", "0.2.0")).toBe(
      "AI-Chatrooms_0.2.0_AppImage-sources.tar",
    );
    expect(sourceArchiveTop("AI-Chatrooms_0.2.0_AppImage-sources.tar")).toBe(
      "AI-Chatrooms_0.2.0_AppImage-sources",
    );
    // A Debian file name has no epoch.
    expect(fileVersion("1:237-2build1")).toBe("237-2build1");
    expect(fileVersion("12.3.0-1ubuntu1~22.04.4")).toBe("12.3.0-1ubuntu1~22.04.4");
    expect(sourceFolder("gtk+3.0", "3.24.33-1ubuntu2.2")).toBe("ubuntu/gtk+3.0_3.24.33-1ubuntu2.2");
    expect(sourceFolder("libgudev", "1:237-2build1")).toBe("ubuntu/libgudev_237-2build1");
  });
});

describe("the text of the AppImage", () => {
  const base = `${FIRST_LINE}AI Chatrooms 1.0.0 (Rust target x)\n\nIntro.\n\nRust crates in the program: 1\nnpm packages in the user interface: 1\n\n== Rust crates in the program ==\n\na 1.0\n  Texts: 1\n`;
  const data = {
    packages: [
      entry("libwebkit2gtk-4.1-0", "gpl-library", {
        ownerAccepted: true,
        decision: "owner decision of 2026-12-30",
        note: "A note.",
      }),
      entry("libgtk-3-0", "lgpl", { choice: "LGPL-2+" }),
      entry("libglib2.0-0", "library-not-gpl"),
    ],
    buildFiles: [{ path: "usr/lib/gio/modules/giomodule.cache", madeBy: "gio-querymodules" }],
    tools: [
      {
        name: "AppRun",
        path: "AppRun.wrapped",
        project: "P",
        pin: "pin",
        licence: "MIT",
        texts: ["a.txt"],
      },
      {
        name: "Runtime",
        place: "the start of the AppImage file",
        project: "Q",
        pin: "pin2",
        licence: "MIT",
        texts: ["a.txt", "b.txt"],
        source: ["https://example.com/q", "https://example.com/r"],
        sourceArchive: [
          {
            file: "q-1.0.tar.xz",
            url: "https://github.com/q/q-1.0.tar.xz",
            sha256: "a".repeat(64),
            part: "Q 1.0 (LGPL 2.1)",
          },
        ],
      },
    ],
  };
  function sample() {
    const { entries } = checkSystemPackages(
      [
        pkg("libwebkit2gtk-4.1-0", {
          files: ["usr/lib/libwebkit2gtk-4.1.so.0", "usr/lib/libjavascriptcoregtk-4.1.so.0"],
        }),
        pkg("libgtk-3-0", { files: ["usr/lib/libgtk-3.so.0", "usr/lib/libgdk-3.so.0"] }),
        pkg("libglib2.0-0", { files: ["usr/lib/libglib-2.0.so.0"] }),
      ],
      data,
    );
    return addSystemSection(
      base,
      renderSystemSection(
        entries,
        data,
        {
          "a.txt": "The MIT text.",
          "b.txt": "The B text.",
          "common-licenses/GPL-2": "The GPL 2 text.",
          "common-licenses/GPL-3": "The GPL 3 text.",
        },
        "Ubuntu 22.04.5 LTS",
        {
          product: "AI Chatrooms",
          version: "1.0.0",
          repository: "https://example.com/app",
          issues: "https://example.com/app/issues",
        },
        { texts: ["GPL-2", "GPL-3"], aliases: new Map([["GPL", "GPL-3"]]) },
      ),
      entries.length,
    );
  }

  test("the count, an entry for each package with its class, source and copyright path, the build files and the tools", () => {
    const text = sample();
    expect(text).toContain(
      "npm packages in the user interface: 1\nSystem packages in the AppImage: 3\n\n== Rust crates in the program ==",
    );
    expect(text).toContain(
      "\nlibgtk-3-0 1.0-1\n  Class: lgpl (LGPL-2+)\n  Files: usr/lib/libgtk-3.so.0, usr/lib/libgdk-3.so.0\n  Source: libgtk-3-0-src 1.0-1, https://launchpad.net/ubuntu/+source/libgtk-3-0-src/1.0-1\n  Source in the release: AI-Chatrooms_1.0.0_AppImage-sources/ubuntu/libgtk-3-0-src_1.0-1 in AI-Chatrooms_1.0.0_AppImage-sources.tar\n  Copyright file in the AppImage: usr/share/doc/libgtk-3-0/copyright\n",
    );
    // A package of another class has no source in the archive (#619).
    expect(text).toContain(
      "\n  Source: libglib2.0-0-src 1.0-1, https://launchpad.net/ubuntu/+source/libglib2.0-0-src/1.0-1\n  Copyright file in the AppImage: usr/share/doc/libglib2.0-0/copyright\n",
    );
    // Where the source is: the file next to the AppImage in the same release,
    // and Launchpad as the second way (#619).
    expect(text.replace(/\s+/g, " ")).toContain(
      "The source of the GPL and LGPL code: the release of AI Chatrooms 1.0.0 on GitHub (https://example.com/app/releases/tag/v1.0.0) holds the file AI-Chatrooms_1.0.0_AppImage-sources.tar next to this AppImage, so the source is at the same place as the AppImage.",
    );
    expect(text.replace(/\s+/g, " ")).toContain(
      "The Launchpad page of each entry is a second place to get the source.",
    );
    expect(text).toContain("\nusr/lib/gio/modules/giomodule.cache\n  Made by: gio-querymodules\n");
    expect(text).toContain(
      "\nlibwebkit2gtk-4.1-0 1.0-1\n  Class: gpl-library (accepted: owner decision of 2026-12-30)\n",
    );
    expect(text).toContain("/copyright\n  Note: A note.\n");
    expect(text).toContain(
      "\nRuntime\n  File: the start of the AppImage file\n  Project: Q\n  Pinned: pin2\n  Licence: MIT\n  Source: https://example.com/q\n          https://example.com/r\n  Source in the release: AI-Chatrooms_1.0.0_AppImage-sources/runtime in AI-Chatrooms_1.0.0_AppImage-sources.tar\n    (q-1.0.tar.xz: Q 1.0 (LGPL 2.1))\n  Texts: T1, T2\n",
    );
    // The licence texts that the copyright files name, each one time.
    expect(text).toContain(
      "\nLicence texts in the AppImage: usr/share/common-licenses/GPL-2,\n  usr/share/common-licenses/GPL-3, usr/share/common-licenses/GPL\n  GPL is GPL-3\n",
    );
    expect(text).toContain("\n---- usr/share/common-licenses/GPL-2 ----\n\nThe GPL 2 text.\n");
    expect(text.split("The GPL 3 text.").length - 1).toBe(1);
    // The source of the app itself, and where to ask when a link is dead.
    expect(text.replace(/\s+/g, " ")).toContain(
      "If a link of a source does not work, ask at https://example.com/app/issues. The source of AI Chatrooms 1.0.0 itself is https://example.com/app/tree/v1.0.0.",
    );
    // Two tools with the same text share one copy.
    expect(text.split("The MIT text.").length - 1).toBe(1);
    expect(text).toMatch(/\(Ubuntu 22\.04\.5\s+LTS\)/);
    expect(sample()).toBe(text);
  });

  test("the smoke test: WebKitGTK, GTK and GLib, and each copyright file in the image; the Debian package has no section", () => {
    const text = sample();
    expect(checkSystemNotices(text)).toBeUndefined();
    expect(checkSystemNotices(text, () => true)).toBeUndefined();
    expect(checkSystemNotices(text, (path) => !path.includes("libglib"))).toBe(
      "the AppImage does not hold the copyright files usr/share/doc/libglib2.0-0/copyright",
    );
    expect(checkSystemNotices(text, (path) => !path.endsWith("/GPL"))).toBe(
      "the AppImage does not hold the licence texts usr/share/common-licenses/GPL",
    );
    expect(
      checkSystemNotices(text.replace(/^Licence texts in the AppImage:.*$/m, "No list.")),
    ).toBe("the notices file of the AppImage names no licence text of usr/share/common-licenses");
    // The place of the source of each GPL and LGPL part (#619).
    expect(
      checkSystemNotices(
        text.replace(/^ {2}Source in the release: \S+\/ubuntu\/libgtk-3-0-src_1\.0-1 .*\n/m, ""),
      ),
    ).toBe("the notices file of the AppImage gives no place in the source archive for libgtk-3-0");
    expect(
      checkSystemNotices(text.replace(/^ {2}Source in the release: \S+\/runtime .*\n/m, "")),
    ).toBe(
      "the notices file of the AppImage gives no place in the source archive for the source of the runtime",
    );
    expect(
      checkSystemNotices(
        text.replace(
          / in AI-Chatrooms_1\.0\.0_AppImage-sources\.tar\n {4}\(/,
          " in other.tar\n    (",
        ),
      ),
    ).toBe(
      "the notices file of the AppImage names more than one source archive: AI-Chatrooms_1.0.0_AppImage-sources.tar, other.tar",
    );
    expect(copyleftSourcesOfNotices(text)).toEqual({
      packages: [
        {
          package: "libgtk-3-0",
          version: "1.0-1",
          class: "lgpl",
          source: "libgtk-3-0-src",
          sourceVersion: "1.0-1",
          folder: "AI-Chatrooms_1.0.0_AppImage-sources/ubuntu/libgtk-3-0-src_1.0-1",
          archive: "AI-Chatrooms_1.0.0_AppImage-sources.tar",
        },
        {
          package: "libwebkit2gtk-4.1-0",
          version: "1.0-1",
          class: "gpl-library",
          source: "libwebkit2gtk-4.1-0-src",
          sourceVersion: "1.0-1",
          folder: "AI-Chatrooms_1.0.0_AppImage-sources/ubuntu/libwebkit2gtk-4.1-0-src_1.0-1",
          archive: "AI-Chatrooms_1.0.0_AppImage-sources.tar",
        },
      ],
      runtime: {
        folder: "AI-Chatrooms_1.0.0_AppImage-sources/runtime",
        archive: "AI-Chatrooms_1.0.0_AppImage-sources.tar",
      },
    });
    expect(checkNoSystemNotices(text)).toMatch(/has the section/);
    expect(checkNoSystemNotices(base)).toBeUndefined();
    expect(checkSystemNotices(base)).toBe(
      `the notices file of the AppImage has no section "${SYSTEM_TITLE}"`,
    );
    expect(
      checkSystemNotices(text.replace("usr/lib/libglib-2.0.so.0", "usr/lib/libother.so.0")),
    ).toBe("the notices file of the AppImage names no library of GLib");
    expect(
      checkSystemNotices(
        text.replace("System packages in the AppImage: 3", "System packages in the AppImage: 4"),
      ),
    ).toBe("the notices file of the AppImage counts 4 packages, but names 3 copyright files");
    expect(REQUIRED_LIBRARIES.map((each) => each.name)).toEqual(["WebKitGTK", "GTK", "GLib"]);
    expect(() => addSystemSection(text, "", 1)).toThrow(/system section already/);
    expect(() => addSystemSection("Other text\n", "", 1)).toThrow(/does not start with/);
  });
});

describe("the licence texts of usr/share/common-licenses", () => {
  test("the names that a copyright file points to, with the end of a sentence cut", () => {
    const text = [
      "On Debian systems, the complete text can be found in /usr/share/common-licenses/GPL-2.",
      "See `/usr/share/common-licenses/LGPL-2.1'.",
      'in "/usr/share/common-licenses/GPL-3.0".',
      "see /usr/share/common-licenses/CC0-1.0’ and /usr/share/common-licenses/GPL-2 again.",
    ].join("\n");
    expect(commonLicenceNames(text)).toEqual(["CC0-1.0", "GPL-2", "GPL-3.0", "LGPL-2.1"]);
    expect(commonLicenceNames("no pointer")).toEqual([]);
  });

  test("a name is a pinned text or an alias of one; any other name fails", () => {
    const data = {
      licenceTexts: { texts: { "GPL-2": "a", "GPL-3": "b" }, aliases: { GPL: "GPL-3", X: "Y" } },
    };
    const result = licenceTextsFor(["GPL", "GPL-2", "MPL-9", "X"], data);
    expect(result.texts).toEqual(["GPL-2", "GPL-3"]);
    expect([...result.aliases]).toEqual([["GPL", "GPL-3"]]);
    expect(result.failures).toEqual([
      "a copyright file names /usr/share/common-licenses/MPL-9, and scripts/notices/system-texts/common-licenses has no such text: add the text of base-files and its SHA-256 to licenceTexts of system.json",
      "a copyright file names /usr/share/common-licenses/X, and scripts/notices/system-texts/common-licenses has no such text: add the text of base-files and its SHA-256 to licenceTexts of system.json",
    ]);
  });

  test("each pinned text is in the repository with its SHA-256; a changed text throws", () => {
    const data = JSON.parse(readFileSync(join(root, "scripts", "notices", "system.json"), "utf8"));
    const texts = toolTexts(data);
    for (const name of Object.keys(data.licenceTexts.texts)) {
      expect(texts[`common-licenses/${name}`].length).toBeGreaterThan(1000);
    }
    for (const target of Object.values(data.licenceTexts.aliases)) {
      expect(data.licenceTexts.texts[target]).toBeDefined();
    }
    expect(Object.keys(data.licenceTexts.texts)).toEqual(
      expect.arrayContaining(["GPL-2", "GPL-3", "LGPL-2", "LGPL-2.1", "LGPL-3", "MPL-2.0"]),
    );
    const wrong = { licenceTexts: { texts: { "GPL-2": "0".repeat(64) } } };
    expect(() => toolTexts(wrong)).toThrow(/has the SHA-256 .* not the pinned/);
  });
});

describe("the data of the repository", () => {
  const data = JSON.parse(readFileSync(join(root, "scripts", "notices", "system.json"), "utf8"));

  test("system.json: one entry for each name, sorted, with a known class and a reason", () => {
    const names = data.packages.map((e) => e.package);
    expect(names).toEqual([...names].sort());
    expect(new Set(names).size).toBe(names.length);
    for (const e of data.packages) {
      expect(Object.keys(CLASSES)).toContain(e.class);
      expect(e.reason.length).toBeGreaterThan(10);
      // The owner decided each gpl-library entry (2026-12-30); no entry needs the owner.
      if (OWNER_CLASSES.includes(e.class)) {
        expect(e.ownerAccepted).toBe(true);
        expect(e.decision).toBe("owner decision of 2026-12-30");
      } else {
        expect(e.ownerAccepted).toBeUndefined();
      }
      expect(e.class).not.toBe("needs-owner");
    }
    // The libraries that the review found with GPL code in them.
    const gpl = data.packages.filter((e) => e.class === "gpl-library").map((e) => e.package);
    expect(gpl).toEqual(
      expect.arrayContaining(["libjbig0", "libayatana-ido3-0.4-0", "libayatana-indicator3-7"]),
    );
  });

  test("the tools: each pin is the one of scripts/release-linux.mjs, each text is in the repository", () => {
    const linux = readFileSync(join(root, "scripts", "release-linux.mjs"), "utf8");
    for (const tool of data.tools) {
      for (const hash of tool.pin.match(/[0-9a-f]{64}/g) ?? [])
        expect(linux).toContain(`"${hash}"`);
      if (tool.sha256 !== undefined) expect(tool.pin).toContain(tool.sha256);
    }
    const texts = toolTexts(data);
    for (const tool of data.tools) {
      expect(texts[tool.texts[0]]).toMatch(/Permission is hereby granted/);
      for (const name of tool.texts) expect(texts[name].length).toBeGreaterThan(400);
    }
    // The runtime is a static program: each part has its text and its source.
    const runtime = data.tools.find((t) => t.place !== undefined);
    expect(runtime.texts).toHaveLength(8);
    expect(runtime.source[0]).toContain("https://github.com/AppImage/type2-runtime/tree/20251108");
    expect(linux).toContain("runtime-20251108");
    const cli = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).devDependencies[
      "@tauri-apps/cli"
    ];
    expect(
      data.tools.find((t) => t.path === "apprun-hooks/linuxdeploy-plugin-gtk.sh").pin,
    ).toContain(`@tauri-apps/cli ${cli}`);
  });

  test("the release build adds the notices before it packs the AppImage", () => {
    const linux = readFileSync(join(root, "scripts", "release-linux.mjs"), "utf8");
    const write = linux.indexOf("writeAppImageNotices({");
    const pack = linux.indexOf('["--no-appstream", "--comp", "zstd"');
    expect(write).toBeGreaterThan(linux.indexOf("TRAY_LIBRARY))"));
    // The files that the app does not need leave the AppDir before the notices.
    expect(linux).toContain('const UNUSED_FOLDERS = ["usr/lib/girepository-1.0"];');
    expect(linux).toContain('const LOADERS = "usr/lib/gdk-pixbuf-2.0/2.10.0/loaders";');
    expect(linux.indexOf("for (const folder of UNUSED_FOLDERS)")).toBeGreaterThan(0);
    expect(linux.indexOf("for (const folder of UNUSED_FOLDERS)")).toBeLessThan(write);
    expect(linux.indexOf('if (!name.endsWith(".so"))')).toBeLessThan(write);
    expect(pack).toBeGreaterThan(write);
  });
});
