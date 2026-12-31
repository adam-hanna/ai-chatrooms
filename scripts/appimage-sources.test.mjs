// @vitest-environment node
// The tests of the source archive of the AppImage (scripts/appimage-sources.mjs,
// #619). Each package, version, file and answer of Launchpad here is invented:
// the tests send no request.

import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, posix, win32 } from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, test } from "vitest";
import { addSystemSection, renderSystemSection, sourceArchiveName } from "./appimage-notices.mjs";
import {
  archiveNames,
  checkDsc,
  checkSourceArchive,
  checkSourceFiles,
  choosePublication,
  downloadFile,
  fetchJson,
  LAUNCHPAD_API,
  LAUNCHPAD_HOSTS,
  LIMITS,
  parseDsc,
  publicationsUrl,
  RUNTIME_HOSTS,
  request,
  runTar,
  runtimeSourceFiles,
  SourcesError,
  sourcePackages,
  tarHeader,
  unpackSourceArchive,
  urlProblem,
  writeSourceArchive,
} from "./appimage-sources.mjs";
import { FIRST_LINE } from "./third-party-notices.mjs";

const sha = (bytes) => createHash("sha256").update(bytes).digest("hex");

const SAVED = { ...LIMITS };
beforeAll(() => {
  LIMITS.waitMs = 0;
});
afterEach(() => {
  Object.assign(LIMITS, SAVED, { waitMs: 0 });
});
afterAll(() => {
  Object.assign(LIMITS, SAVED);
});

let dir;
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "appimage-sources-"));
});
afterEach(() => {
  rmSync(dir, { recursive: true, force: true });
});

// ---- An invented archive on Launchpad ----

const SERIES = "jammy";
const LONG = "a-source-package-with-a-long-name-for-the-tar-test";

/** The files of an invented source package, with its .dsc file. */
function sourcePackage(source, version, upstream) {
  const fileVersion = version.replace(/^\d+:/, "");
  const orig = Buffer.from(`the upstream source of ${source} ${upstream}\n`);
  const debian = Buffer.from(`the packaging of ${source} ${fileVersion}\n`);
  const files = {
    [`${source}_${upstream}.orig.tar.xz`]: orig,
    [`${source}_${fileVersion}.debian.tar.xz`]: debian,
  };
  const sums = Object.entries(files)
    .map(([name, bytes]) => ` ${sha(bytes)} ${bytes.length} ${name}`)
    .join("\n");
  files[`${source}_${fileVersion}.dsc`] = Buffer.from(
    `-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA512\n\nFormat: 3.0 (quilt)\nSource: ${source}\nVersion: ${version}\nChecksums-Sha256:\n${sums}\n- -- a dash line\n-----BEGIN PGP SIGNATURE-----\n\nabc\n-----END PGP SIGNATURE-----\n`,
  );
  return { source, version, files };
}

const PACKAGES = [
  sourcePackage("foo", "1.0-1", "1.0"),
  sourcePackage("bar", "1:2.0-1ubuntu0.1", "2.0"),
  sourcePackage(LONG, "3.0-1", "3.0"),
];
const RUNTIME_FILE = Buffer.from("the source of the runtime library\n");
const DATA = {
  tools: [
    {
      name: "Runtime",
      place: "the start of the AppImage file",
      project: "Q",
      pin: "pin",
      licence: "MIT",
      texts: ["a.txt"],
      sourceArchive: [
        {
          file: "lib-1.0.tar.xz",
          url: "https://github.com/example/lib/releases/download/1.0/lib-1.0.tar.xz",
          sha256: sha(RUNTIME_FILE),
          size: RUNTIME_FILE.length,
          part: "lib 1.0 (LGPL 2.1)",
        },
      ],
    },
  ],
};

/** The entries of the notices: two packages of one source, a GPL one, and one of another class. */
const ENTRIES = [
  { package: "libfoo1", version: "1.0-1", source: "foo", sourceVersion: "1.0-1", class: "lgpl" },
  {
    package: "libfoo-data",
    version: "1.0-1",
    source: "foo",
    sourceVersion: "1.0-1",
    class: "lgpl",
  },
  {
    package: "libbar2",
    version: "1:2.0-1ubuntu0.1",
    source: "bar",
    sourceVersion: "1:2.0-1ubuntu0.1",
    class: "gpl-library",
  },
  { package: "liblong0", version: "3.0-1", source: LONG, sourceVersion: "3.0-1", class: "lgpl" },
  { package: "libz1", version: "1.3", source: "zlib", sourceVersion: "1.3", class: "permissive" },
].map((entry) => ({
  ...entry,
  files: [`usr/lib/${entry.package}.so`],
}));

function json(value) {
  return new Response(JSON.stringify(value), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

function redirect(location, status = 303) {
  return new Response(null, { status, headers: { location } });
}

/**
 * A fake of Launchpad and GitHub. `change(url)` can give another answer for a
 * URL. It records each URL that a request reaches.
 */
function fakeServer({ change = () => undefined, packages = PACKAGES } = {}) {
  const seen = [];
  const fetchImpl = async (url, init) => {
    seen.push(url);
    expect(init.redirect).toBe("manual");
    expect(init.signal).toBeInstanceOf(AbortSignal);
    const changed = change(url, init);
    if (changed !== undefined) return typeof changed === "function" ? changed() : changed;
    const parsed = new URL(url);
    const op = parsed.searchParams.get("ws.op");
    if (op === "getPublishedSources") {
      const item = packages.find(
        (each) =>
          each.source === parsed.searchParams.get("source_name") &&
          each.version === parsed.searchParams.get("version"),
      );
      expect(parsed.searchParams.get("distro_series")).toBe(`${LAUNCHPAD_API}/ubuntu/${SERIES}`);
      return json({
        entries:
          item === undefined
            ? []
            : [
                {
                  source_package_name: item.source,
                  source_package_version: item.version,
                  pocket: "Security",
                  status: "Superseded",
                  archive_link: `${LAUNCHPAD_API}/ubuntu/+archive/primary`,
                  distro_series_link: `${LAUNCHPAD_API}/ubuntu/${SERIES}`,
                  self_link: `${LAUNCHPAD_API}/ubuntu/+archive/primary/+sourcepub/${packages.indexOf(item) + 1}`,
                },
              ],
      });
    }
    if (op === "sourceFileUrls") {
      expect(parsed.searchParams.get("include_meta")).toBe("true");
      const item = packages[Number(parsed.pathname.split("/").at(-1)) - 1];
      return json(
        Object.entries(item.files).map(([name, bytes]) => ({
          url: `https://launchpad.net/ubuntu/+archive/primary/+sourcefiles/${item.source}/${item.version}/${name}`,
          size: bytes.length,
          sha256: sha(bytes),
        })),
      );
    }
    if (parsed.hostname === "launchpad.net") {
      return redirect(`https://launchpadlibrarian.net/123/${parsed.pathname.split("/").at(-1)}`);
    }
    if (parsed.hostname === "launchpadlibrarian.net") {
      const name = parsed.pathname.split("/").at(-1);
      const bytes = packages.map((item) => item.files[name]).find(Boolean);
      return bytes === undefined ? new Response("", { status: 404 }) : new Response(bytes);
    }
    if (parsed.hostname === "github.com") {
      return redirect("https://release-assets.githubusercontent.com/asset/1", 302);
    }
    if (parsed.hostname === "release-assets.githubusercontent.com") {
      return new Response(RUNTIME_FILE);
    }
    return new Response("", { status: 404 });
  };
  return { fetchImpl, seen };
}

/** The notices of an AppImage with the entries (as writeAppImageNotices writes them). */
function noticesFor(entries, version = "1.0.0") {
  const base = `${FIRST_LINE}AI Chatrooms ${version} (Rust target x)\n\nIntro.\n\nRust crates in the program: 1\n\n== Rust crates in the program ==\n\na 1.0\n`;
  return addSystemSection(
    base,
    renderSystemSection(entries, DATA, { "a.txt": "The text." }, "Ubuntu 22.04.5 LTS", {
      product: "AI Chatrooms",
      version,
      repository: "https://example.com/app",
      issues: "https://example.com/app/issues",
    }),
    entries.length,
  );
}

async function build(server = fakeServer(), entries = ENTRIES) {
  const lines = [];
  const out = join(dir, "out", sourceArchiveName("AI Chatrooms", "1.0.0"));
  const result = await writeSourceArchive({
    entries,
    product: "AI Chatrooms",
    version: "1.0.0",
    out,
    log: (line) => lines.push(line),
    series: SERIES,
    fetchImpl: server.fetchImpl,
    data: DATA,
  });
  return { out, lines, result, seen: server.seen };
}

// ---- The tests ----

describe("the list of source packages", () => {
  test("one item for each source package and version of the classes gpl-library and lgpl", () => {
    expect(sourcePackages(ENTRIES)).toEqual([
      { source: LONG, version: "3.0-1", packages: ["liblong0"] },
      { source: "bar", version: "1:2.0-1ubuntu0.1", packages: ["libbar2"] },
      { source: "foo", version: "1.0-1", packages: ["libfoo-data", "libfoo1"] },
    ]);
  });

  test("the pinned runtime files of system.json: one tool, plain names, a SHA-256, a host of the list", () => {
    expect(runtimeSourceFiles(DATA)).toEqual(DATA.tools[0].sourceArchive);
    const bad = (change) => () =>
      runtimeSourceFiles({
        tools: [{ sourceArchive: [{ ...DATA.tools[0].sourceArchive[0], ...change }] }],
      });
    expect(bad({ url: "https://example.com/lib.tar.xz" })).toThrow(/not on an allowed host/);
    expect(bad({ sha256: "abc" })).toThrow(/no SHA-256 for lib-1.0.tar.xz/);
    expect(bad({ file: "../lib.tar.xz" })).toThrow(/the runtime file name/);
    expect(bad({ size: undefined })).toThrow(/no size \(1 to \d+ bytes\) for lib-1.0.tar.xz/);
    expect(bad({ size: LIMITS.fileBytes + 1 })).toThrow(/no size/);
    expect(() => runtimeSourceFiles({ tools: [] })).toThrow(/0 tools with a sourceArchive/);
  });

  test("the pinned runtime sources of the repository: libfuse of type2-runtime and the runtime of the release", () => {
    const data = JSON.parse(
      readFileSync(new URL("./notices/system.json", import.meta.url), "utf8"),
    );
    const runtime = data.tools.find((tool) => tool.sourceArchive !== undefined);
    const files = runtimeSourceFiles(data);
    // The version rule of the runtime notices: libfuse of the licence text,
    // and the release of the pinned runtime (TOOLS.runtime of release-linux.mjs).
    const fuse = /libfuse (\d+\.\d+\.\d+)/.exec(runtime.licence)[1];
    const release = /release (\d+)/.exec(runtime.project)[1];
    const linux = readFileSync(new URL("./release-linux.mjs", import.meta.url), "utf8");
    expect(linux).toContain(`releases/download/${release}/runtime-x86_64`);
    expect(files.map((file) => file.file)).toEqual([
      `fuse-${fuse}.tar.xz`,
      `type2-runtime-${release}.tar.gz`,
    ]);
    expect(files[0].url).toBe(
      `https://github.com/libfuse/libfuse/releases/download/fuse-${fuse}/fuse-${fuse}.tar.xz`,
    );
    expect(files[1].url).toBe(
      `https://github.com/AppImage/type2-runtime/archive/refs/tags/${release}.tar.gz`,
    );
    // The sizes of the two files as the proof run of 30 December 2026 got them.
    expect(files.map((file) => file.size)).toEqual([4589124, 31045]);
    expect(runtime.versionsFrom).toContain(
      `libfuse ${fuse} from scripts/common/install-dependencies.sh of type2-runtime ${release}`,
    );
  });
});

describe("the URLs", () => {
  test("only https on a host of the list, with no user and no port", () => {
    expect(urlProblem("https://launchpad.net/a", LAUNCHPAD_HOSTS)).toBeUndefined();
    expect(urlProblem("http://launchpad.net/a", LAUNCHPAD_HOSTS)).toMatch(/not an https URL/);
    expect(urlProblem("https://launchpad.net.example.com/a", LAUNCHPAD_HOSTS)).toMatch(
      /not on an allowed host/,
    );
    expect(urlProblem("https://user@launchpad.net/a", LAUNCHPAD_HOSTS)).toMatch(/user/);
    expect(urlProblem("https://launchpad.net:8443/a", LAUNCHPAD_HOSTS)).toMatch(/port/);
    expect(urlProblem("no url", LAUNCHPAD_HOSTS)).toMatch(/not a URL/);
    expect(urlProblem("https://github.com/a", LAUNCHPAD_HOSTS)).toMatch(/not on an allowed host/);
    expect(urlProblem("https://github.com/a", RUNTIME_HOSTS)).toBeUndefined();
  });

  test("the hosts: Launchpad for the Ubuntu sources, GitHub for the pinned runtime files", () => {
    expect(LAUNCHPAD_HOSTS).toEqual([
      "api.launchpad.net",
      "launchpad.net",
      "launchpadlibrarian.net",
    ]);
    expect(RUNTIME_HOSTS).toEqual([
      "github.com",
      "codeload.github.com",
      "objects.githubusercontent.com",
      "release-assets.githubusercontent.com",
    ]);
  });

  test("the query of the publications of an exact version", () => {
    const url = new URL(publicationsUrl("gtk+3.0", "3.24.33-1ubuntu2.2", "jammy"));
    expect(url.origin + url.pathname).toBe("https://api.launchpad.net/1.0/ubuntu/+archive/primary");
    expect(url.search).toContain("source_name=gtk%2B3.0");
    expect(Object.fromEntries(url.searchParams)).toEqual({
      "ws.op": "getPublishedSources",
      source_name: "gtk+3.0",
      version: "3.24.33-1ubuntu2.2",
      exact_match: "true",
      distro_series: "https://api.launchpad.net/1.0/ubuntu/jammy",
    });
  });
});

describe("the version rule", () => {
  const item = { source: "foo", version: "1.0-1", series: "jammy" };
  const publication = (extra) => ({
    source_package_name: "foo",
    source_package_version: "1.0-1",
    pocket: "Updates",
    status: "Published",
    archive_link: `${LAUNCHPAD_API}/ubuntu/+archive/primary`,
    distro_series_link: `${LAUNCHPAD_API}/ubuntu/jammy`,
    self_link: `${LAUNCHPAD_API}/ubuntu/+archive/primary/+sourcepub/7`,
    ...extra,
  });

  test("a publication of the exact version in Release, Security or Updates, Published first", () => {
    const superseded = publication({
      status: "Superseded",
      pocket: "Security",
      self_link: `${LAUNCHPAD_API}/ubuntu/+archive/primary/+sourcepub/6`,
    });
    expect(choosePublication({ entries: [superseded, publication()] }, item).publication).toEqual(
      publication(),
    );
    // A version that left the index of its pocket still counts: its files
    // are the same.
    expect(choosePublication({ entries: [superseded] }, item).publication).toEqual(superseded);
    expect(
      choosePublication({ entries: [publication({ pocket: "Release" })] }, item).publication,
    ).toBeDefined();
  });

  test("a version only in -proposed, in another series, in another archive, or of another package fails", () => {
    const fails = (entries) => choosePublication({ entries }, item).problem;
    expect(fails([publication({ pocket: "Proposed", status: "Deleted" })])).toBe(
      "Launchpad has no publication of this version in the Ubuntu archive of jammy (pockets Release, Security, Updates; states Published, Superseded); it has only: Proposed Deleted. The package does not come from the Ubuntu archive, or the version is wrong",
    );
    expect(fails([publication({ status: "Deleted" })])).toMatch(/it has only: Updates Deleted/);
    // A published version in a pocket that does not count.
    expect(fails([publication({ pocket: "Proposed" })])).toMatch(
      /no publication of this version .*; it has only: Proposed Published\./,
    );
    expect(fails([publication({ pocket: "Backports" })])).toMatch(
      /it has only: Backports Published/,
    );
    expect(fails([publication({ distro_series_link: `${LAUNCHPAD_API}/ubuntu/noble` })])).toMatch(
      /^Launchpad has no publication of this version in the Ubuntu archive of jammy/,
    );
    expect(
      fails([publication({ archive_link: `${LAUNCHPAD_API}/~someone/+archive/ubuntu/ppa` })]),
    ).toMatch(/no publication/);
    expect(fails([publication({ source_package_version: "1.0-1ubuntu1" })])).toMatch(
      /no publication/,
    );
    expect(fails([publication({ source_package_name: "foo2" })])).toMatch(/no publication/);
    expect(fails([])).toMatch(/no publication/);
    expect(choosePublication(undefined, item).problem).toMatch(/no publication/);
    expect(fails([publication({ self_link: "https://example.com/x" })])).toBe(
      "Launchpad gives the publication link https://example.com/x",
    );
  });

  test("the file list: Launchpad links of the exact version, plain names, sizes, SHA-256 and one .dsc", () => {
    const item = { source: "bar", version: "1:2.0-1" };
    const file = (name, extra) => ({
      url: `https://launchpad.net/ubuntu/+archive/primary/+sourcefiles/bar/1:2.0-1/${name}`,
      size: 10,
      sha256: "b".repeat(64),
      ...extra,
    });
    const good = [file("bar_2.0-1.dsc"), file("bar_2.0.orig.tar.gz")];
    expect(checkSourceFiles(good, item)).toEqual({
      dsc: "bar_2.0-1.dsc",
      files: [
        { name: "bar_2.0-1.dsc", url: good[0].url, size: 10, sha256: "b".repeat(64) },
        { name: "bar_2.0.orig.tar.gz", url: good[1].url, size: 10, sha256: "b".repeat(64) },
      ],
    });
    // The folder of the version can have the epoch or not.
    expect(
      checkSourceFiles(
        good.map((each) => ({ ...each, url: each.url.replace("/1:2.0-1/", "/2.0-1/") })),
        item,
      ).problems,
    ).toBeUndefined();
    const problems = (list) => checkSourceFiles(list, item).problems;
    expect(problems([])).toEqual(["Launchpad lists no file of this version"]);
    expect(problems([...good, file("x", { url: "https://example.com/bar_2.0.tar" })])).toEqual([
      "https://example.com/bar_2.0.tar is not on an allowed host (launchpad.net)",
    ]);
    expect(
      problems([...good, file("x", { url: good[1].url.replace("/bar/", "/other/") })]),
    ).toEqual([
      `${good[1].url.replace("/bar/", "/other/")} is not a file link of bar 1:2.0-1 on Launchpad`,
    ]);
    expect(
      problems([...good, file("x", { url: good[1].url.replace("/1:2.0-1/", "/2.0-2/") })]),
    ).toHaveLength(1);
    expect(problems([...good, file("other_1.0.tar.gz")])).toEqual([
      'Launchpad gives the file name "other_1.0.tar.gz"',
    ]);
    // A name with a folder in it.
    expect(problems([...good, file("bar_%2Fetc")])).toEqual([
      'Launchpad gives the file name "bar_/etc"',
    ]);
    expect(problems([good[0], file("bar_2.0.orig.tar.gz", { sha256: "B" })])).toEqual([
      "Launchpad gives no SHA-256 for bar_2.0.orig.tar.gz",
    ]);
    expect(
      problems([good[0], file("bar_2.0.orig.tar.gz", { size: LIMITS.fileBytes + 1 })]),
    ).toEqual([`Launchpad gives the size ${LIMITS.fileBytes + 1} for bar_2.0.orig.tar.gz`]);
    expect(problems([...good, good[1]])).toEqual(["Launchpad lists bar_2.0.orig.tar.gz two times"]);
    expect(problems([good[1]])).toEqual([
      "Launchpad lists the .dsc files (none), not exactly bar_2.0-1.dsc",
    ]);
    expect(problems([...good, file("bar_2.0-2.dsc")])).toEqual([
      "Launchpad lists the .dsc files bar_2.0-1.dsc, bar_2.0-2.dsc, not exactly bar_2.0-1.dsc",
    ]);
  });

  test("the .dsc file: the same package, version and files as Launchpad gives", () => {
    const item = PACKAGES[1];
    const dsc = parseDsc(item.files["bar_2.0-1ubuntu0.1.dsc"].toString("utf8"));
    expect(dsc.source).toBe("bar");
    expect(dsc.version).toBe("1:2.0-1ubuntu0.1");
    expect(dsc.files.map((file) => file.name)).toEqual([
      "bar_2.0.orig.tar.xz",
      "bar_2.0-1ubuntu0.1.debian.tar.xz",
    ]);
    const files = Object.entries(item.files).map(([name, bytes]) => ({
      name,
      size: bytes.length,
      sha256: sha(bytes),
    }));
    const name = "bar_2.0-1ubuntu0.1.dsc";
    expect(checkDsc(dsc, item, files, name)).toEqual([]);
    expect(checkDsc({ ...dsc, version: "2.0-1ubuntu0.1" }, item, files, name)).toEqual([
      "the .dsc file names the version 2.0-1ubuntu0.1",
    ]);
    expect(checkDsc({ ...dsc, source: "baz" }, item, files, name)).toEqual([
      "the .dsc file names the source baz",
    ]);
    expect(
      checkDsc(dsc, item, [...files, { name: "bar_extra.tar", size: 1, sha256: "c" }], name),
    ).toEqual(["Launchpad gives bar_extra.tar, which the .dsc file does not list"]);
    expect(checkDsc(dsc, item, files.slice(1), name)).toEqual([
      "the .dsc file lists bar_2.0.orig.tar.xz, which Launchpad does not give",
    ]);
    expect(
      checkDsc(
        dsc,
        item,
        files.map((file) => ({ ...file, sha256: "d".repeat(64) })),
        name,
      ),
    ).toHaveLength(2);
    expect(checkDsc({ ...dsc, files: [] }, item, [files[2]], name)).toEqual([
      "the .dsc file lists no file (Checksums-Sha256)",
    ]);
    // An unsigned .dsc file.
    expect(
      parseDsc(`Source: x\nVersion: 1\nChecksums-Sha256:\n ${"e".repeat(64)} 3 x_1.tar\n`),
    ).toEqual({
      source: "x",
      version: "1",
      files: [{ name: "x_1.tar", size: 3, sha256: "e".repeat(64) }],
    });
  });
});

describe("the requests", () => {
  test("a redirect to a host that is not on the list is refused, with no request to it", async () => {
    const server = fakeServer({
      change: (url) =>
        url.startsWith("https://launchpad.net/") ? redirect("https://example.com/file") : undefined,
    });
    await expect(build(server)).rejects.toThrow(
      /https:\/\/example\.com\/file is not on an allowed host \(api\.launchpad\.net, launchpad\.net, launchpadlibrarian\.net\)/,
    );
    expect(server.seen.some((url) => url.includes("example.com"))).toBe(false);
  });

  test("a time limit for each try, and at most three tries for a network error or a 5xx", async () => {
    let calls = 0;
    const fetchImpl = async (_url, init) => {
      calls += 1;
      expect(init.signal).toBeInstanceOf(AbortSignal);
      if (calls < 3) return new Response("", { status: 503 });
      return new Response("ok");
    };
    const log = [];
    const text = await request("https://api.launchpad.net/x?ws.op=y", {
      hosts: LAUNCHPAD_HOSTS,
      limitMs: 1000,
      consume: (response) => response.text(),
      fetchImpl,
      log: (line) => log.push(line),
    });
    expect(text).toBe("ok");
    expect(calls).toBe(3);
    expect(log).toEqual([
      "try 1 of https://api.launchpad.net/x failed: https://api.launchpad.net/x gives HTTP 503; next try",
      "try 2 of https://api.launchpad.net/x failed: https://api.launchpad.net/x gives HTTP 503; next try",
    ]);
    calls = 0;
    const timeout = async () => {
      calls += 1;
      throw new DOMException("The operation was aborted due to timeout", "TimeoutError");
    };
    await expect(
      request("https://api.launchpad.net/x", {
        hosts: LAUNCHPAD_HOSTS,
        limitMs: 1,
        consume: () => undefined,
        fetchImpl: timeout,
      }),
    ).rejects.toThrow("https://api.launchpad.net/x: The operation was aborted due to timeout");
    expect(calls).toBe(LIMITS.tries);
    // A 404 does not come right with a new try.
    calls = 0;
    await expect(
      request("https://api.launchpad.net/x", {
        hosts: LAUNCHPAD_HOSTS,
        limitMs: 1000,
        consume: () => undefined,
        fetchImpl: async () => {
          calls += 1;
          return new Response("", { status: 404 });
        },
      }),
    ).rejects.toThrow("https://api.launchpad.net/x gives HTTP 404");
    expect(calls).toBe(1);
  });

  test("a download with another SHA-256 or more bytes fails after the tries, and leaves no file", async () => {
    let calls = 0;
    const fetchImpl = async () => {
      calls += 1;
      return new Response("other bytes");
    };
    const path = join(dir, "file");
    await expect(
      downloadFile(
        "https://launchpadlibrarian.net/1/x",
        path,
        { size: 11, sha256: "f".repeat(64) },
        {
          hosts: LAUNCHPAD_HOSTS,
          fetchImpl,
        },
      ),
    ).rejects.toThrow(
      `https://launchpadlibrarian.net/1/x gives 11 bytes with the SHA-256 ${sha("other bytes")}, not 11 bytes with ${"f".repeat(64)}`,
    );
    expect(calls).toBe(LIMITS.tries);
    await expect(
      downloadFile(
        "https://launchpadlibrarian.net/1/x",
        path,
        { size: 5, sha256: sha("other bytes") },
        {
          hosts: LAUNCHPAD_HOSTS,
          fetchImpl,
        },
      ),
    ).rejects.toThrow("https://launchpadlibrarian.net/1/x gives more than 5 bytes");
    expect(existsSync(path)).toBe(false);
    expect(existsSync(`${path}.part`)).toBe(false);
  });

  test("an answer of the API stops at its size limit while it streams", async () => {
    LIMITS.apiBytes = 10;
    let pulls = 0;
    // A long answer (8000 bytes in chunks of 8): a read that stops at the
    // limit pulls only the first chunks.
    const endless = () =>
      new Response(
        new ReadableStream({
          pull(controller) {
            pulls += 1;
            controller.enqueue(new TextEncoder().encode("12345678"));
            if (pulls === 1000) controller.close();
          },
        }),
      );
    await expect(
      fetchJson("https://api.launchpad.net/1.0/x?ws.op=y", { fetchImpl: async () => endless() }),
    ).rejects.toThrow("https://api.launchpad.net/1.0/x gives more than 10 bytes");
    expect(pulls).toBeLessThan(5);
    expect(
      await fetchJson("https://api.launchpad.net/1.0/x", {
        fetchImpl: async () => new Response('{"a":1}'),
      }),
    ).toEqual({ a: 1 });
  });

  test("the time limit of the whole step: each request that is left fails at once, and the list prints", async () => {
    LIMITS.stepMs = 300;
    // A file host that never answers: only a signal ends a request.
    const server = fakeServer({
      change: (url, init) =>
        new URL(url).hostname === "launchpadlibrarian.net"
          ? () =>
              new Promise((_resolve, reject) => {
                init.signal.addEventListener("abort", () => reject(init.signal.reason));
              })
          : undefined,
    });
    const started = Date.now();
    const run = build(server);
    await expect(run).rejects.toThrow(
      /^the source archive of the AppImage fails \(4\):\n {2}- liblong0 \(source .*\): the source step used its time limit of 0\.005 minutes/,
    );
    await expect(run).rejects.toThrow(
      /- the runtime source lib-1\.0\.tar\.xz: the source step used its time limit/,
    );
    expect(Date.now() - started).toBeLessThan(5_000);
  });
});

describe("the archive", () => {
  test("the tar header of a long path uses the prefix field", () => {
    const path = `top/ubuntu/${LONG}_3.0-1/${LONG}_3.0.orig.tar.xz`;
    expect(path.length).toBeGreaterThan(100);
    const header = tarHeader(path, 5);
    expect(header.subarray(0, 100).toString().replace(/\0+$/, "")).toBe(`${LONG}_3.0.orig.tar.xz`);
    expect(header.subarray(345, 500).toString().replace(/\0+$/, "")).toBe(
      `top/ubuntu/${LONG}_3.0-1`,
    );
    expect(() => tarHeader(`${"x".repeat(160)}/y`, 1)).toThrow(/too long for the archive/);
  });

  test("the archive holds each source package and the runtime sources, and passes the check of the smoke test", async () => {
    const { out, lines, result, seen } = await build();
    expect(basename(out)).toBe("AI-Chatrooms_1.0.0_AppImage-sources.tar");
    expect(result.items).toHaveLength(3);
    // Each request goes to a host of the lists.
    for (const url of seen) {
      expect([...LAUNCHPAD_HOSTS, ...RUNTIME_HOSTS].includes(new URL(url).hostname), url).toBe(
        true,
      );
    }
    expect(lines).toContain(
      "sources: foo 1.0-1 (Launchpad: Security, Superseded) for libfoo-data, libfoo1: 3 files, " +
        Object.values(PACKAGES[0].files).reduce((sum, bytes) => sum + bytes.length, 0) +
        " bytes, size and SHA-256 checked, the .dsc file agrees",
    );
    expect(lines).toContain(
      `sources: runtime lib-1.0.tar.xz: ${RUNTIME_FILE.length} bytes, SHA-256 ${sha(RUNTIME_FILE)} (pinned in system.json)`,
    );
    expect(lines.at(-1)).toMatch(
      /^sources: wrote AI-Chatrooms_1\.0\.0_AppImage-sources\.tar: 3 source packages and 1 runtime files, \d+ bytes of sources, \d+ bytes in all$/,
    );
    // The tar program of the system reads it.
    const listing = runTar(out, ["-t"], dir);
    expect(listing.status, listing.stderr).toBe(0);
    const top = "AI-Chatrooms_1.0.0_AppImage-sources";
    expect(listing.stdout.split(/\r?\n/).filter(Boolean)).toEqual([
      `${top}/README.txt`,
      `${top}/SHA256SUMS`,
      `${top}/runtime/lib-1.0.tar.xz`,
      `${top}/ubuntu/${LONG}_3.0-1/${LONG}_3.0-1.debian.tar.xz`,
      `${top}/ubuntu/${LONG}_3.0-1/${LONG}_3.0-1.dsc`,
      `${top}/ubuntu/${LONG}_3.0-1/${LONG}_3.0.orig.tar.xz`,
      `${top}/ubuntu/bar_2.0-1ubuntu0.1/bar_2.0-1ubuntu0.1.debian.tar.xz`,
      `${top}/ubuntu/bar_2.0-1ubuntu0.1/bar_2.0-1ubuntu0.1.dsc`,
      `${top}/ubuntu/bar_2.0-1ubuntu0.1/bar_2.0.orig.tar.xz`,
      `${top}/ubuntu/foo_1.0-1/foo_1.0-1.debian.tar.xz`,
      `${top}/ubuntu/foo_1.0-1/foo_1.0-1.dsc`,
      `${top}/ubuntu/foo_1.0-1/foo_1.0.orig.tar.xz`,
    ]);
    const unpacked = join(dir, "unpacked");
    expect(unpackSourceArchive(out, unpacked)).toBeUndefined();
    const readme = readFileSync(join(unpacked, top, "README.txt"), "utf8");
    expect(readme).toContain("AI-Chatrooms_1.0.0_x86_64.AppImage of the same release");
    expect(readme).toContain(
      "\nbar 1:2.0-1ubuntu0.1\n  Folder: ubuntu/bar_2.0-1ubuntu0.1\n  For: libbar2\n  Launchpad: https://launchpad.net/ubuntu/+source/bar/1:2.0-1ubuntu0.1\n",
    );
    const check = (text = noticesFor(ENTRIES)) =>
      checkSourceArchive({
        noticesText: text,
        folder: unpacked,
        archiveName: "AI-Chatrooms_1.0.0_AppImage-sources.tar",
        data: DATA,
      });
    expect(check()).toBeUndefined();
    // The notices of another version name another archive.
    expect(check(noticesFor(ENTRIES, "1.0.1"))).toBe(
      "the notices of the AppImage name the source archive AI-Chatrooms_1.0.1_AppImage-sources.tar, not AI-Chatrooms_1.0.0_AppImage-sources.tar",
    );
    // A package of the notices with no source package in the archive fails, by name.
    expect(
      check(
        noticesFor([
          ...ENTRIES,
          {
            package: "libnew1",
            version: "4.0-1",
            source: "new",
            sourceVersion: "4.0-1",
            class: "lgpl",
            files: ["usr/lib/libnew1.so"],
          },
        ]),
      ),
    ).toBe("libnew1 (source new 4.0-1): the archive has no ubuntu/new_4.0-1/new_4.0-1.dsc");
    rmSync(join(unpacked, top, "ubuntu", "bar_2.0-1ubuntu0.1", "bar_2.0-1ubuntu0.1.dsc"));
    expect(check()).toMatch(
      /^libbar2 \(source bar 1:2\.0-1ubuntu0\.1\): the archive has no ubuntu\/bar_2\.0-1ubuntu0\.1\/bar_2\.0-1ubuntu0\.1\.dsc\n {2}- SHA256SUMS of the archive does not agree with its files$/,
    );
  });

  test("a changed file, a missing file of the .dsc, a missing runtime file and an extra package fail", async () => {
    const { out } = await build();
    const unpacked = join(dir, "unpacked");
    expect(unpackSourceArchive(out, unpacked)).toBeUndefined();
    const top = join(unpacked, "AI-Chatrooms_1.0.0_AppImage-sources");
    const check = () =>
      checkSourceArchive({
        noticesText: noticesFor(ENTRIES),
        folder: unpacked,
        archiveName: "AI-Chatrooms_1.0.0_AppImage-sources.tar",
        data: DATA,
      });
    writeFileSync(join(top, "ubuntu", "foo_1.0-1", "foo_1.0.orig.tar.xz"), "changed");
    rmSync(join(top, "runtime", "lib-1.0.tar.xz"));
    writeFileSync(join(top, "ubuntu", "extra"), "x");
    const text = check();
    expect(text).toContain(
      "libfoo1 (source foo 1.0-1): foo_1.0.orig.tar.xz has another size or SHA-256 than the .dsc file lists",
    );
    expect(text).toContain("the archive has no runtime/lib-1.0.tar.xz");
    expect(text).toContain(
      "the archive holds source packages that the notices do not name: ubuntu/extra",
    );
    expect(text).toContain("SHA256SUMS of the archive does not agree with its files");
    rmSync(top, { recursive: true });
    expect(check()).toBe(
      "the source archive must hold only the folder AI-Chatrooms_1.0.0_AppImage-sources, it holds ",
    );
  });

  test("a source package with no publication and a runtime file with another SHA-256 both fail, by name", async () => {
    const server = fakeServer({
      packages: PACKAGES.filter((item) => item.source !== "bar"),
      change: (url) =>
        url.startsWith("https://release-assets.githubusercontent.com/")
          ? () => new Response("other")
          : undefined,
    });
    const run = build(server);
    await expect(run).rejects.toThrow(SourcesError);
    await expect(run).rejects.toThrow(
      /^the source archive of the AppImage fails \(2\):\n {2}- libbar2 \(source bar 1:2\.0-1ubuntu0\.1\): Launchpad has no publication of this version in the Ubuntu archive of jammy .*\n {2}- the runtime source lib-1\.0\.tar\.xz: https:\/\/github\.com\/example\/lib\/releases\/download\/1\.0\/lib-1\.0\.tar\.xz gives 5 bytes with the SHA-256 [0-9a-f]{64}, not 34 bytes with [0-9a-f]{64}$/,
    );
  });

  test("a .dsc file that does not agree with the file list of Launchpad fails in the build, by name", async () => {
    // The .dsc file of foo lists another SHA-256 for its orig file. Launchpad
    // lists the true size and SHA-256 of each file, so each download passes.
    const foo = PACKAGES[0];
    const dscName = "foo_1.0-1.dsc";
    const wrong = foo.files[dscName]
      .toString("utf8")
      .replace(sha(foo.files["foo_1.0.orig.tar.xz"]), "0".repeat(64));
    const packages = [
      { ...foo, files: { ...foo.files, [dscName]: Buffer.from(wrong) } },
      ...PACKAGES.slice(1),
    ];
    await expect(build(fakeServer({ packages }))).rejects.toThrow(
      /^the source archive of the AppImage fails \(1\):\n {2}- libfoo-data, libfoo1 \(source foo 1\.0-1\): foo_1\.0\.orig\.tar\.xz has another size or SHA-256 than the \.dsc file lists$/,
    );
  });

  test("the sum of the listed sizes over the limit: no file is downloaded", async () => {
    const server = fakeServer();
    const listed = PACKAGES.flatMap((item) => Object.values(item.files));
    LIMITS.totalBytes =
      listed.reduce((sum, bytes) => sum + bytes.length, 0) + RUNTIME_FILE.length - 1;
    await expect(build(server)).rejects.toThrow(
      `the source archive of the AppImage fails (1):\n  - the sources have ${LIMITS.totalBytes + 1} bytes, more than the limit of ${LIMITS.totalBytes} bytes for a release file; no file was downloaded`,
    );
    expect(server.seen.filter((url) => !url.startsWith(LAUNCHPAD_API))).toEqual([]);
  });

  test("the name of the archive comes from a Windows path and a POSIX path alike", () => {
    const expected = {
      name: "AI-Chatrooms_1.0.0_AppImage-sources.tar",
      top: "AI-Chatrooms_1.0.0_AppImage-sources",
    };
    expect(
      archiveNames(
        "C:\\Users\\runner\\AppData\\Local\\Temp\\x\\out\\AI-Chatrooms_1.0.0_AppImage-sources.tar",
        win32,
      ),
    ).toEqual(expected);
    expect(archiveNames("/tmp/x/out/AI-Chatrooms_1.0.0_AppImage-sources.tar", posix)).toEqual(
      expected,
    );
    expect(archiveNames(join("a", "b", "AI-Chatrooms_1.0.0_AppImage-sources.tar"))).toEqual(
      expected,
    );
  });

  test("an AppImage with no package of the two classes fails", async () => {
    await expect(
      build(
        fakeServer(),
        ENTRIES.filter((entry) => entry.class === "permissive"),
      ),
    ).rejects.toThrow(
      "the AppImage has no package of the classes gpl-library and lgpl: the notices need a new look",
    );
  });
});
