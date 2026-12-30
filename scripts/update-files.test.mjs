// @vitest-environment node
// The tests of scripts/write-latest-json.mjs and scripts/verify-update-files.mjs
// (docs/design-updater.md, sections 10.4, 10.5 and 16, U6).
//
// Each key is made by the test at run time, in memory or in a new temporary
// folder, and is deleted with the folder. No key is in the repository. The
// tests use no network.

import { spawnSync } from "node:child_process";
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import {
  checkLatestJson,
  checkNotesText,
  checkUpdaterConfig,
  checkVersion,
  ENDPOINT,
  NOTES_LIMIT,
  PLATFORMS,
  readPublicKey,
  readSignatureFile,
  updateFileNames,
  main as verifyMain,
  verifySignature,
} from "./verify-update-files.mjs";
import { latestJson, pubDateNow, writeLatestJson } from "./write-latest-json.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const VERIFY = join(root, "scripts", "verify-update-files.mjs");
const WRITE = join(root, "scripts", "write-latest-json.mjs");
const TAURI_CLI = join(root, "node_modules", "@tauri-apps", "cli", "tauri.js");
const VERSION = "0.3.0";
const NOTES = "Version 0.3.0.\n\nThe app updates itself.";
const DATE = "2027-01-15T10:00:00Z";

/** A minisign key pair in the format of the Tauri CLI, made in memory. */
function makeKey() {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const raw = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url");
  const keyId = randomBytes(8);
  const text = `untrusted comment: minisign public key: ${keyId.toString("hex").toUpperCase()}\n${Buffer.concat([Buffer.from("Ed"), keyId, raw]).toString("base64")}\n`;
  return { privateKey, keyId, pubkey: Buffer.from(text).toString("base64") };
}

/**
 * The text of a `.sig` file, as `tauri signer sign` writes it. `version: null`
 * gives a signature with no version.
 */
function signData(key, data, { version = VERSION, algorithm = "ED", trusted } = {}) {
  const message = algorithm === "ED" ? createHash("blake2b512").update(data).digest() : data;
  const signature = sign(null, message, key.privateKey);
  const comment =
    trusted ??
    `timestamp:1798000000\tfile:payload${version === null ? "" : `\tversion:${version}`}`;
  const global = sign(null, Buffer.concat([signature, Buffer.from(comment)]), key.privateKey);
  const first = Buffer.concat([Buffer.from(algorithm), key.keyId, signature]).toString("base64");
  const text = `untrusted comment: signature from tauri secret key\n${first}\ntrusted comment: ${comment}\n${global.toString("base64")}\n`;
  return Buffer.from(text).toString("base64");
}

function config(pubkey, changes = {}) {
  return {
    productName: "AI Chatrooms",
    plugins: {
      updater: {
        pubkey,
        endpoints: [ENDPOINT],
        requireSignedVersion: true,
        windows: { installMode: "passive" },
        ...changes,
      },
    },
  };
}

let dir;
let key;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "aichatrooms-update-files-"));
  key = makeKey();
});

afterEach(() => {
  rmSync(dir, { recursive: true, force: true });
});

/** A release folder: the three update files, their `.sig` files, the notes and latest.json. */
function makeRelease({ version = VERSION, signer = key } = {}) {
  const files = join(dir, "files");
  mkdirSync(files, { recursive: true });
  for (const name of Object.values(updateFileNames(version))) {
    const data = randomBytes(4096);
    writeFileSync(join(files, name), data);
    writeFileSync(join(files, `${name}.sig`), signData(signer, data, { version }));
  }
  const notes = join(dir, "notes.md");
  writeFileSync(notes, `${NOTES}\n`);
  const latest = join(files, "latest.json");
  writeLatestJson({ version, notesPath: notes, dir: files, out: latest, pubDate: DATE });
  const pubkey = join(dir, "updater.key.pub");
  writeFileSync(pubkey, key.pubkey);
  return { files, notes, latest, pubkey };
}

function readLatest(path) {
  return JSON.parse(readFileSync(path, "utf8"));
}

function check(release, latest = readLatest(release.latest)) {
  checkLatestJson({
    latest,
    dir: release.files,
    version: VERSION,
    publicKey: readPublicKey(key.pubkey),
    notes: readFileSync(release.notes, "utf8"),
  });
}

function run(script, args, env = {}) {
  const result = spawnSync(process.execPath, [script, ...args], {
    encoding: "utf8",
    env: { ...process.env, ...env },
  });
  return { status: result.status, stdout: result.stdout, stderr: result.stderr };
}

describe("the version and the notes", () => {
  test("a version of the form MAJOR.MINOR.PATCH with an optional -rc.N", () => {
    for (const good of ["0.2.0", "0.2.0-rc.1", "10.20.30", "1.0.0-rc.12"]) {
      expect(checkVersion(good)).toBe(good);
    }
    for (const bad of [
      "",
      "v0.2.0",
      "0.2",
      "0.2.0-beta.1",
      "0.2.0-rc",
      "01.2.3",
      "0.2.0\n",
      "0.2.0-rc.01",
      "0.2.0+1",
    ]) {
      expect(() => checkVersion(bad)).toThrow(/MAJOR\.MINOR\.PATCH/);
    }
  });

  test("plain text of at most 600 characters, with no link", () => {
    expect(checkNotesText(" Fixes.\r\nMore fixes.\n\n")).toBe("Fixes.\nMore fixes.");
    expect(checkNotesText("é".repeat(NOTES_LIMIT))).toHaveLength(NOTES_LIMIT);
    expect(() => checkNotesText("é".repeat(NOTES_LIMIT + 1))).toThrow(/601 characters/);
    expect(() => checkNotesText(" \n ")).toThrow(/empty/);
    expect(() => checkNotesText("See https://example.org")).toThrow(/link/);
    expect(() => checkNotesText("See www.example.org")).toThrow(/link/);
    expect(() => checkNotesText("A <a href=x>link</a>")).toThrow(/HTML/);
    expect(() => checkNotesText("A bell \u0007")).toThrow(/control/);
    expect(() => checkNotesText("A next line \u0085 here")).toThrow(/control/);
    expect(() => checkNotesText("C1 \u009b")).toThrow(/control/);
    for (const mark of ["\u202e", "\u202a", "\u2066", "\u2069", "\u200f", "\u061c"]) {
      expect(() => checkNotesText(`Fixes ${mark}exe.txt`)).toThrow(/direction/);
    }
    expect(checkNotesText("1 < 2, and tabs\tare good")).toBe("1 < 2, and tabs\tare good");
  });

  test("each notes file of docs/releases has the name of a version and valid notes", () => {
    const folder = join(root, "docs", "releases");
    const names = readdirSync(folder);
    expect(names.length).toBeGreaterThan(0);
    for (const name of names) {
      expect(name).toMatch(/\.md$/);
      checkVersion(name.slice(0, -".md".length));
      checkNotesText(readFileSync(join(folder, name), "utf8"));
    }
  });
});

describe("write-latest-json", () => {
  test("writes the version, the notes, the date and exactly the three platforms", () => {
    const release = makeRelease();
    const latest = readLatest(release.latest);
    const names = updateFileNames(VERSION);
    expect(Object.keys(latest)).toEqual(["version", "notes", "pub_date", "platforms"]);
    expect(latest.version).toBe(VERSION);
    expect(latest.notes).toBe(NOTES);
    expect(latest.pub_date).toBe(DATE);
    expect(Object.keys(latest.platforms)).toEqual(PLATFORMS.map(({ key: name }) => name));
    for (const [platform, name] of Object.entries(names)) {
      expect(latest.platforms[platform]).toEqual({
        url: `https://github.com/adam-hanna/ai-chatrooms/releases/download/v${VERSION}/${name}`,
        signature: readFileSync(join(release.files, `${name}.sig`), "utf8").trim(),
      });
    }
    expect(names).toEqual({
      "darwin-aarch64-app": "AI-Chatrooms_0.3.0_aarch64.app.tar.gz",
      "windows-x86_64-nsis": "AI-Chatrooms_0.3.0_x64-setup.exe",
      "linux-x86_64-appimage": "AI-Chatrooms_0.3.0_x86_64.AppImage",
    });
  });

  test("the date of now has no fraction of a second", () => {
    expect(pubDateNow(new Date("2027-01-15T10:00:00.123Z"))).toBe(DATE);
  });

  test("refuses a missing signature, a bad version, a bad date and bad notes", () => {
    const signatures = Object.fromEntries(
      Object.values(updateFileNames(VERSION)).map((name) => [name, "c2ln"]),
    );
    const good = { version: VERSION, notes: NOTES, pubDate: DATE, signatures };
    expect(latestJson(good).version).toBe(VERSION);
    const [first] = Object.keys(signatures);
    expect(() => latestJson({ ...good, signatures: { ...signatures, [first]: "" } })).toThrow(
      /no signature/,
    );
    expect(() => latestJson({ ...good, version: "0.3" })).toThrow(/MAJOR/);
    expect(() => latestJson({ ...good, pubDate: "2027-01-15" })).toThrow(/date/);
    expect(() => latestJson({ ...good, notes: "x".repeat(NOTES_LIMIT + 1) })).toThrow(/limit/);
  });

  test("the command line: a missing notes file and a missing .sig file fail", () => {
    const release = makeRelease();
    const out = join(dir, "out.json");
    const args = ["--version", VERSION, "--dir", release.files, "--out", out, "--date", DATE];
    expect(run(WRITE, [...args, "--notes", release.notes]).status).toBe(0);
    expect(readLatest(out)).toEqual(readLatest(release.latest));
    const missingNotes = run(WRITE, [...args, "--notes", join(dir, "none.md")]);
    expect(missingNotes.status).toBe(1);
    expect(missingNotes.stderr).toMatch(/notes file .* does not exist/);
    rmSync(join(release.files, `${updateFileNames(VERSION)["windows-x86_64-nsis"]}.sig`));
    const missingSig = run(WRITE, [...args, "--notes", release.notes]);
    expect(missingSig.status).toBe(1);
    expect(missingSig.stderr).toMatch(/signature file .*x64-setup\.exe\.sig does not exist/);
    expect(run(WRITE, ["--check-notes", release.notes]).status).toBe(0);
    writeFileSync(release.notes, "Read https://example.org");
    expect(run(WRITE, ["--check-notes", release.notes]).status).toBe(1);
    expect(run(WRITE, ["--unknown"]).status).toBe(1);
  });
});

describe("verify-update-files", () => {
  test("accepts the files of a release and latest.json", () => {
    check(makeRelease());
  });

  test("refuses a changed file", () => {
    const release = makeRelease();
    const file = join(release.files, updateFileNames(VERSION)["darwin-aarch64-app"]);
    const data = readFileSync(file);
    data[100] ^= 1;
    writeFileSync(file, data);
    expect(() => check(release)).toThrow(/does not match the file and the key/);
  });

  test("refuses another key", () => {
    const release = makeRelease({ signer: makeKey() });
    expect(() => check(release)).toThrow(/another key/);
  });

  test("refuses a signature with no version, and a wrong version", () => {
    const data = randomBytes(64);
    const publicKey = readPublicKey(key.pubkey);
    const verifyWith = (signature) =>
      verifySignature({ data, signature, publicKey, version: VERSION });
    expect(verifyWith(signData(key, data))).toMatch(/version:0\.3\.0$/);
    expect(() => verifyWith(signData(key, data, { version: null }))).toThrow(/has no version/);
    expect(() => verifyWith(signData(key, data, { version: "0.2.9" }))).toThrow(
      /for the version 0\.2\.9, not 0\.3\.0/,
    );
    expect(() => verifyWith(signData(key, data, { version: "v0.3.0" }))).toThrow(/v0\.3\.0/);
    const twice = signData(key, data, { trusted: "version:0.3.0\tversion:0.3.0" });
    expect(() => verifyWith(twice)).toThrow(/more than one version/);
  });

  test("refuses an old package announced as a new version", () => {
    const release = makeRelease();
    const old = updateFileNames(VERSION);
    const signatures = {};
    for (const [platform, name] of Object.entries(updateFileNames("0.3.1"))) {
      writeFileSync(join(release.files, name), readFileSync(join(release.files, old[platform])));
      const signature = readFileSync(join(release.files, `${old[platform]}.sig`), "utf8");
      writeFileSync(join(release.files, `${name}.sig`), signature);
      signatures[name] = signature.trim();
    }
    const latest = latestJson({ version: "0.3.1", notes: NOTES, pubDate: DATE, signatures });
    expect(() =>
      checkLatestJson({
        latest,
        dir: release.files,
        version: "0.3.1",
        publicKey: readPublicKey(key.pubkey),
      }),
    ).toThrow(/for the version 0\.3\.0, not 0\.3\.1/);
  });

  test("refuses a changed trusted comment and a legacy signature", () => {
    const data = randomBytes(64);
    const publicKey = readPublicKey(key.pubkey);
    const text = Buffer.from(signData(key, data), "base64").toString("utf8");
    const changed = Buffer.from(text.replace("version:0.3.0", "version:0.3.1")).toString("base64");
    expect(() =>
      verifySignature({ data, signature: changed, publicKey, version: "0.3.1" }),
    ).toThrow(/trusted comment/);
    const legacy = signData(key, data, { algorithm: "Ed" });
    expect(() => verifySignature({ data, signature: legacy, publicKey, version: VERSION })).toThrow(
      /prehashed/,
    );
    expect(() =>
      verifySignature({ data, signature: "not base64!", publicKey, version: VERSION }),
    ).toThrow(/base64/);
  });

  test("refuses each form of a signature that the plugin cannot decode", () => {
    const data = randomBytes(64);
    const publicKey = readPublicKey(key.pubkey);
    const good = signData(key, data);
    const verifyWith = (signature) =>
      verifySignature({ data, signature, publicKey, version: VERSION });
    expect(verifyWith(good)).toMatch(/version:0\.3\.0$/);
    const plain = Buffer.from(good, "base64").toString("utf8");
    expect(plain.startsWith("untrusted comment:")).toBe(true);
    for (const bad of [
      plain,
      `${good}\n`,
      `${good}\r\n`,
      ` ${good}`,
      `${good.slice(0, 40)}\n${good.slice(40)}`,
    ]) {
      expect(() => verifyWith(bad)).toThrow(/one line of base64/);
    }
    const sig = join(dir, "file.sig");
    writeFileSync(sig, `${good}\n`);
    expect(() => readSignatureFile(sig)).toThrow(/one line of base64/);
    writeFileSync(sig, good);
    expect(readSignatureFile(sig)).toBe(good);
  });

  test("refuses a signature of a pre-release for the stable version, and the reverse", () => {
    const data = randomBytes(64);
    const publicKey = readPublicKey(key.pubkey);
    const rc = signData(key, data, { version: "0.3.0-rc.1" });
    expect(() => verifySignature({ data, signature: rc, publicKey, version: "0.3.0" })).toThrow(
      /for the version 0\.3\.0-rc\.1, not 0\.3\.0/,
    );
    const stable = signData(key, data, { version: "0.3.0" });
    expect(() =>
      verifySignature({ data, signature: stable, publicKey, version: "0.3.0-rc.1" }),
    ).toThrow(/for the version 0\.3\.0, not 0\.3\.0-rc\.1/);
    expect(verifySignature({ data, signature: rc, publicKey, version: "0.3.0-rc.1" })).toMatch(
      /version:0\.3\.0-rc\.1$/,
    );
  });

  test("refuses no version and a wrong version in latest.json", () => {
    const release = makeRelease();
    const latest = readLatest(release.latest);
    const { version: _, ...noVersion } = latest;
    expect(() => check(release, noVersion)).toThrow(/exactly the keys/);
    expect(() => check(release, { ...latest, version: "0.3.1" })).toThrow(
      /version "0\.3\.1", not 0\.3\.0/,
    );
  });

  test("refuses a fourth platform key, a missing one and an extra key of an entry", () => {
    const release = makeRelease();
    const latest = readLatest(release.latest);
    const darwin = latest.platforms["darwin-aarch64-app"];
    expect(() =>
      check(release, { ...latest, platforms: { ...latest.platforms, "linux-x86_64": darwin } }),
    ).toThrow(/exactly the keys/);
    const { "windows-x86_64-nsis": _, ...two } = latest.platforms;
    expect(() => check(release, { ...latest, platforms: two })).toThrow(/exactly the keys/);
    const extra = {
      ...latest.platforms,
      "darwin-aarch64-app": { ...darwin, with_elevated_task: true },
    };
    expect(() => check(release, { ...latest, platforms: extra })).toThrow(/exactly the keys/);
    expect(() => check(release, { ...latest, extra: 1 })).toThrow(/exactly the keys/);
  });

  test("refuses a URL of another repository, of another tag and of another file", () => {
    const release = makeRelease();
    const latest = readLatest(release.latest);
    const name = updateFileNames(VERSION)["darwin-aarch64-app"];
    const urls = [
      `https://github.com/someone-else/ai-chatrooms/releases/download/v${VERSION}/${name}`,
      `https://github.com/adam-hanna/ai-chatrooms/releases/download/v0.2.0/${name}`,
      `https://github.com/adam-hanna/ai-chatrooms/releases/download/v${VERSION}/other.tar.gz`,
      `http://github.com/adam-hanna/ai-chatrooms/releases/download/v${VERSION}/${name}`,
    ];
    for (const url of urls) {
      const entry = { ...latest.platforms["darwin-aarch64-app"], url };
      const platforms = { ...latest.platforms, "darwin-aarch64-app": entry };
      expect(() => check(release, { ...latest, platforms })).toThrow(/has the URL/);
    }
  });

  test("refuses a signature in latest.json that differs from its .sig file", () => {
    const release = makeRelease();
    const latest = readLatest(release.latest);
    const entry = latest.platforms["linux-x86_64-appimage"];
    const other = { ...entry, signature: latest.platforms["darwin-aarch64-app"].signature };
    const platforms = { ...latest.platforms, "linux-x86_64-appimage": other };
    expect(() => check(release, { ...latest, platforms })).toThrow(/differs from/);
  });

  test("refuses notes that differ from the notes file, and a bad date", () => {
    const release = makeRelease();
    const latest = readLatest(release.latest);
    expect(() => check(release, { ...latest, notes: "Other notes." })).toThrow(/notes file/);
    expect(() => check(release, { ...latest, pub_date: "yesterday" })).toThrow(/UTC time/);
  });

  test("the command line: a changed pubkey in tauri.conf.json fails", () => {
    const release = makeRelease();
    const args = ["--dir", release.files, "--version", VERSION, "--latest", release.latest];
    const good = join(dir, "good.conf.json");
    writeFileSync(good, JSON.stringify(config(key.pubkey)));
    const ok = run(VERIFY, [...args, "--config", good, "--notes", release.notes]);
    expect(ok.stderr).toMatch(/latest\.json and the signatures are good/);
    expect(ok.status).toBe(0);
    const changed = join(dir, "changed.conf.json");
    writeFileSync(changed, JSON.stringify(config(makeKey().pubkey)));
    const refused = run(VERIFY, [...args, "--config", changed]);
    expect(refused.status).toBe(1);
    expect(refused.stderr).toMatch(/FAIL: .*another key/);
    const none = join(dir, "none.conf.json");
    writeFileSync(none, JSON.stringify({ productName: "AI Chatrooms" }));
    const missing = run(VERIFY, [...args, "--config", none]);
    expect(missing.status).toBe(1);
    expect(missing.stderr).toMatch(/no plugins\.updater\.pubkey/);
    expect(run(VERIFY, [...args, "--pubkey", release.pubkey]).status).toBe(0);
    expect(run(VERIFY, ["--dir", release.files, "--latest", release.latest]).status).toBe(1);
  });

  test("the command line: one file, as in the test of a backup (section 13)", () => {
    const file = join(dir, "test.txt");
    writeFileSync(file, "test\n");
    writeFileSync(`${file}.sig`, signData(key, readFileSync(file), { version: "0.0.0" }));
    const pubkey = join(dir, "updater.key.pub");
    writeFileSync(pubkey, key.pubkey);
    const good = run(VERIFY, ["--file", file, "--version", "0.0.0", "--pubkey", pubkey]);
    expect(good.status).toBe(0);
    expect(good.stderr).toMatch(/the signature is good: test\.txt, version 0\.0\.0/);
    const wrong = run(VERIFY, ["--file", file, "--version", "0.0.1", "--pubkey", pubkey]);
    expect(wrong.status).toBe(1);
    const missing = run(VERIFY, [
      "--file",
      join(dir, "none"),
      "--version",
      "0.0.0",
      "--pubkey",
      pubkey,
    ]);
    expect(missing.status).toBe(1);
    expect(missing.stderr).toMatch(/does not exist/);
    // A copy of the key file can have one line end at its end, and no more.
    const args = ["--file", file, "--version", "0.0.0", "--pubkey", pubkey];
    writeFileSync(pubkey, `${key.pubkey}\n`);
    expect(run(VERIFY, args).status).toBe(0);
    writeFileSync(pubkey, `${key.pubkey}\n\n`);
    expect(run(VERIFY, args).status).toBe(1);
  });
});

describe("the updater configuration of a release from a tag", () => {
  const configured = (changes, version = "0.2.0", expected) =>
    checkUpdaterConfig({
      config: config(key.pubkey, changes),
      version,
      expectedPubkey: expected ?? key.pubkey,
    });

  test("no plugins.updater: absent below 0.2.0, an error from 0.2.0 on and for its pre-releases", () => {
    const none = { productName: "AI Chatrooms" };
    expect(checkUpdaterConfig({ config: none, version: "0.1.9", expectedPubkey: "" })).toBe(
      "absent",
    );
    for (const version of ["0.2.0", "0.2.0-rc.1", "0.10.0", "1.0.0"]) {
      expect(() => checkUpdaterConfig({ config: none, version, expectedPubkey: "x" })).toThrow(
        /needs it/,
      );
    }
  });

  test("the public key must equal UPDATER_PUBKEY", () => {
    expect(configured({})).toBe("configured");
    expect(configured({}, "0.1.1")).toBe("configured");
    expect(() => configured({}, "0.2.0", makeKey().pubkey)).toThrow(/differs/);
    expect(() => configured({}, "0.2.0", "")).toThrow(/UPDATER_PUBKEY is not set/);
    expect(() => configured({ pubkey: "" })).toThrow(/empty/);
    expect(() => configured({ pubkey: "bm90IGEga2V5" })).toThrow(/not a minisign public key/);
  });

  test("refuses each form of the public key that the plugin cannot decode", () => {
    const plain = Buffer.from(key.pubkey, "base64").toString("utf8");
    expect(plain.startsWith("untrusted comment:")).toBe(true);
    expect(() => readPublicKey(plain)).toThrow(/one line of base64/);
    expect(() => configured({ pubkey: plain }, "0.2.0", plain)).toThrow(/one line of base64/);
    const withEnd = `${key.pubkey}\n`;
    expect(() => configured({ pubkey: withEnd }, "0.2.0", withEnd)).toThrow(/one line of base64/);
    expect(() => configured({}, "0.2.0", withEnd)).toThrow(/UPDATER_PUBKEY is not one line/);
    expect(() => configured({}, "0.2.0", ` ${key.pubkey}`)).toThrow(
      /UPDATER_PUBKEY is not one line/,
    );
    expect(() => configured({ pubkey: ` ${key.pubkey}` }, "0.2.0", ` ${key.pubkey}`)).toThrow(
      /one line of base64/,
    );
  });

  test("refuses each setting that weakens the updater", () => {
    expect(() => configured({ requireSignedVersion: false })).toThrow(/requireSignedVersion/);
    expect(() => configured({ allowDowngrades: true })).toThrow(/allowDowngrades/);
    expect(() => configured({ "allow-downgrades": true })).toThrow(/allow-downgrades/);
    expect(() => configured({ "allow-downgrades": false })).toThrow(/allow-downgrades/);
    expect(() => configured({ "dangerous-insecure-transport-protocol": true })).toThrow(/weaken/);
    expect(() => configured({ "require-signed-version": true })).toThrow(/require-signed-version/);
    expect(() => configured({ dangerousInsecureTransportProtocol: true })).toThrow(/weaken/);
    expect(() => configured({ windows: { dangerousSkip: true } })).toThrow(
      /windows\.dangerousSkip/,
    );
    expect(() => configured({ endpoints: [] })).toThrow(/endpoints/);
    expect(() => configured({ endpoints: [ENDPOINT, ENDPOINT] })).toThrow(/endpoints/);
    expect(() =>
      configured({ endpoints: [ENDPOINT.replace("adam-hanna", "someone-else")] }),
    ).toThrow(/endpoints/);
  });

  test("the command line prints the state on stdout and reads UPDATER_PUBKEY", () => {
    const conf = join(dir, "tauri.conf.json");
    writeFileSync(conf, JSON.stringify(config(key.pubkey)));
    const args = ["--check-config", "--version", "0.2.0", "--config", conf];
    const good = run(VERIFY, args, { UPDATER_PUBKEY: key.pubkey });
    expect(good.status).toBe(0);
    expect(good.stdout).toBe("configured\n");
    expect(run(VERIFY, args, { UPDATER_PUBKEY: makeKey().pubkey }).status).toBe(1);
    expect(run(VERIFY, args, { UPDATER_PUBKEY: "" }).status).toBe(1);
    writeFileSync(conf, JSON.stringify({ productName: "AI Chatrooms" }));
    const absent = run(VERIFY, ["--check-config", "--version", "0.1.0", "--config", conf]);
    expect(absent.stdout).toBe("absent\n");
    expect(run(VERIFY, args).status).toBe(1);
  });

  test("the configuration of this checkout passes the check of its own version", () => {
    const cargo = readFileSync(join(root, "src-tauri", "Cargo.toml"), "utf8");
    const version = /^version = "([^"]*)"$/m.exec(cargo)?.[1];
    const conf = JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"));
    const expectedPubkey = conf.plugins?.updater?.pubkey;
    expect(["absent", "configured"]).toContain(
      checkUpdaterConfig({ config: conf, version, expectedPubkey }),
    );
  });
});

// The real `tauri signer` of node_modules (the same version 2.13.0 as the
// pinned `cargo-tauri` of the job `sign`) makes a throwaway key in the
// temporary folder and signs. So the check reads the true format.
describe.runIf(existsSync(TAURI_CLI))("with the Tauri CLI", () => {
  function tauri(args) {
    // No key variable of the environment reaches the CLI: only the throwaway key.
    const env = Object.fromEntries(
      Object.entries(process.env).filter(([name]) => !name.startsWith("TAURI_SIGNING_")),
    );
    const result = spawnSync(process.execPath, [TAURI_CLI, "signer", ...args], {
      encoding: "utf8",
      env,
    });
    expect(result.status, result.stderr).toBe(0);
  }

  test("a signature of the Tauri CLI passes, and fails for another version and a changed file", () => {
    const secret = join(dir, "throwaway.key");
    const password = randomBytes(16).toString("hex");
    tauri(["generate", "--ci", "-p", password, "-w", secret]);
    const file = join(dir, "AI-Chatrooms_0.3.0_x64-setup.exe");
    writeFileSync(file, randomBytes(1024));
    tauri(["sign", "-f", secret, "-p", password, "--app-version", VERSION, file]);
    const pubkey = `${secret}.pub`;
    expect(verifyMain(["--file", file, "--version", VERSION, "--pubkey", pubkey])).toBe(0);
    expect(verifyMain(["--file", file, "--version", "0.3.1", "--pubkey", pubkey])).toBe(1);
    const conf = join(dir, "tauri.conf.json");
    const text = readFileSync(pubkey, "utf8");
    // The Tauri CLI writes the public key with no line end, in the form of
    // tauri.conf.json and of UPDATER_PUBKEY.
    expect(text).toMatch(/^[A-Za-z0-9+/]+={0,2}$/);
    expect(readFileSync(`${file}.sig`, "utf8")).toMatch(/^[A-Za-z0-9+/]+={0,2}$/);
    writeFileSync(conf, JSON.stringify(config(text)));
    expect(
      checkUpdaterConfig({ config: readLatest(conf), version: VERSION, expectedPubkey: text }),
    ).toBe("configured");
    expect(verifyMain(["--file", file, "--version", VERSION, "--config", conf])).toBe(0);
    writeFileSync(file, randomBytes(1024));
    expect(verifyMain(["--file", file, "--version", VERSION, "--pubkey", pubkey])).toBe(1);
  });
});
