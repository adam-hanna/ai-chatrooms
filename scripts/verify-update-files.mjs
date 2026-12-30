// The check of the update files of a release (docs/design-updater.md,
// sections 10.4 and 10.5).
//
// It uses `node:crypto` only, and no secret key. The public key comes from
// `plugins.updater.pubkey` in src-tauri/tauri.conf.json, or from
// `--pubkey <file>` (the text of `updater.key.pub`, as `tauri signer generate`
// writes it).
//
// Usage:
//
//   One file (the test of a backup of the key, section 13, step 10):
//     node scripts/verify-update-files.mjs --file <file> --version <version> [--pubkey <file>]
//     The signature is `<file>.sig`, or `--signature <file>`.
//
//   A release (the job `verify` of release.yml):
//     node scripts/verify-update-files.mjs --dir <folder> --version <version> \
//       --latest <latest.json> [--notes <file>] [--pubkey <file>]
//     <folder> holds the three update files and their `.sig` files.
//
//   The updater configuration of a release from a tag (the job `version`):
//     UPDATER_PUBKEY=<the repository variable> \
//       node scripts/verify-update-files.mjs --check-config --version <version>
//     It prints `configured` or `absent` on stdout.
//
// `--config <file>` replaces src-tauri/tauri.conf.json (for the tests).
//
// The format of a signature (minisign, as `tauri signer sign` writes it): the
// `.sig` file is the base64 text of four lines:
//
//   untrusted comment: <text>
//   base64("ED" | key ID (8 bytes) | Ed25519 signature of BLAKE2b-512(file))
//   trusted comment: timestamp:<seconds>\tfile:<name>\tversion:<version>
//   base64(Ed25519 signature of (the signature above | the trusted comment))
//
// The public key is the base64 text of two lines: an untrusted comment, and
// base64("Ed" | key ID (8 bytes) | Ed25519 public key (32 bytes)).
//
// The signature, the public key and UPDATER_PUBKEY must each be one line of
// base64 with no space and no line end: the plugin decodes them as they are,
// with no trim. Only a `--pubkey` file can have one line end at its end.
//
// This check is stricter than the plugin: it accepts only the prehashed form
// "ED" (the form of the Tauri CLI), and it needs the exact version text.

import { createHash, createPublicKey, verify as cryptoVerify } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

/** The repository of the releases. The endpoint of section 3 names it. */
export const REPOSITORY = "adam-hanna/ai-chatrooms";

/** The one endpoint of `plugins.updater` (section 3). */
export const ENDPOINT = `https://github.com/${REPOSITORY}/releases/latest/download/latest.json`;

/** `MAJOR.MINOR.PATCH` with an optional `-rc.N`, with no leading zero (section 10.2, rule 1). */
export const VERSION_PATTERN =
  /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc\.(0|[1-9][0-9]*))?$/;

/** The limit of the notes, in characters (section 10.1). */
export const NOTES_LIMIT = 600;

/** The first version that must have `plugins.updater` (section 10.1). */
const FIRST_UPDATER_VERSION = [0, 2, 0];

/**
 * The exact keys of `latest.json` (section 6) and the name of the update file
 * of each one (section 10.1). The names have no space: GitHub changes a space
 * in the name of a release file.
 */
export const PLATFORMS = [
  { key: "darwin-aarch64-app", file: (version) => `AI-Chatrooms_${version}_aarch64.app.tar.gz` },
  { key: "windows-x86_64-nsis", file: (version) => `AI-Chatrooms_${version}_x64-setup.exe` },
  {
    key: "linux-x86_64-appimage",
    file: (version) => `AI-Chatrooms_${version}_x86_64.AppImage`,
  },
];

const LATEST_KEYS = ["version", "notes", "pub_date", "platforms"];
const PLATFORM_ENTRY_KEYS = ["url", "signature"];
const PUB_DATE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/;
const BASE64 = /^[A-Za-z0-9+/]*={0,2}$/;
const SINGLE_LINE_BASE64 = /^[A-Za-z0-9+/]+={0,2}$/;

const root = fileURLToPath(new URL("..", import.meta.url));
const DEFAULT_CONFIG = join(root, "src-tauri", "tauri.conf.json");

/** A refusal of the check. The message names the fault. */
export class UpdateFileError extends Error {}

function refuse(message) {
  throw new UpdateFileError(message);
}

/** Refuses a version outside VERSION_PATTERN. */
export function checkVersion(version) {
  if (typeof version !== "string" || !VERSION_PATTERN.test(version)) {
    refuse(
      `the version ${JSON.stringify(version)} is not of the form MAJOR.MINOR.PATCH with an optional -rc.N`,
    );
  }
  return version;
}

/** The tag of a release: `v<version>`. */
export function tagOf(version) {
  return `v${checkVersion(version)}`;
}

/** The file name of each key of `latest.json`, for a version. */
export function updateFileNames(version) {
  checkVersion(version);
  return Object.fromEntries(PLATFORMS.map(({ key, file }) => [key, file(version)]));
}

/** The URL of an update file of a release. */
export function updateFileUrl(version, name) {
  return `https://github.com/${REPOSITORY}/releases/download/${tagOf(version)}/${name}`;
}

/**
 * The notes of a release (section 10.1): plain text, at most NOTES_LIMIT
 * characters, with no link (section 11, T2). Returns the text with no line
 * end of Windows and no space at the start or the end.
 */
export function checkNotesText(raw) {
  if (typeof raw !== "string") {
    refuse("the notes are not text");
  }
  const text = raw.replace(/\r\n/g, "\n").trim();
  if (text.length === 0) {
    refuse("the notes are empty");
  }
  const length = [...text].length;
  if (length > NOTES_LIMIT) {
    refuse(`the notes have ${length} characters, more than the limit of ${NOTES_LIMIT}`);
  }
  // A control character (C0 other than a line end or a tab, DEL, C1).
  const control = (code) =>
    (code < 0x20 && code !== 0x09 && code !== 0x0a) || (code >= 0x7f && code <= 0x9f);
  if ([...text].some((character) => control(character.codePointAt(0)))) {
    refuse("the notes have a control character");
  }
  // A mark that changes the direction of the text, so that the text shows
  // in another order than it is stored.
  if (/[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u.test(text)) {
    refuse("the notes have a character that changes the direction of the text");
  }
  if (/:\/\/|www\./i.test(text)) {
    refuse("the notes have a link. The notes are plain text, with no link");
  }
  if (/<[a-z/!?]/i.test(text)) {
    refuse("the notes have an HTML tag. The notes are plain text");
  }
  return text;
}

function decodeBase64(text, what) {
  if (typeof text !== "string" || text.length === 0 || !BASE64.test(text)) {
    refuse(`${what} is not base64`);
  }
  const bytes = Buffer.from(text, "base64");
  if (bytes.toString("base64") !== text) {
    refuse(`${what} is not base64`);
  }
  return bytes;
}

/**
 * The lines of a minisign text in the form that the plugin reads: one line of
 * base64, with no space and no line end. The plugin decodes the value as it
 * is, with no trim and no plain form, so each other form must fail here too.
 */
function linesOf(text, what) {
  if (typeof text !== "string" || !SINGLE_LINE_BASE64.test(text)) {
    refuse(`${what} is not one line of base64 with no space and no line end`);
  }
  const lines = decodeBase64(text, what).toString("utf8").split("\n");
  if (lines.length > 0 && lines[lines.length - 1] === "") {
    lines.pop();
  }
  return lines;
}

/**
 * Reads a minisign public key: the value of `plugins.updater.pubkey`, or the
 * text of `updater.key.pub`. Returns the key ID (hex) and the key.
 */
export function readPublicKey(text) {
  if (typeof text !== "string" || text.length === 0) {
    refuse("the public key is empty");
  }
  const lines = linesOf(text, "the public key");
  if (lines.length !== 2 || !lines[0].startsWith("untrusted comment:")) {
    refuse("the public key is not a minisign public key");
  }
  const bytes = decodeBase64(lines[1], "the public key");
  if (bytes.length !== 42 || bytes.subarray(0, 2).toString("latin1") !== "Ed") {
    refuse("the public key is not a minisign Ed25519 public key");
  }
  const key = createPublicKey({
    key: { kty: "OKP", crv: "Ed25519", x: bytes.subarray(10).toString("base64url") },
    format: "jwk",
  });
  return { keyId: bytes.subarray(2, 10).toString("hex").toUpperCase(), key };
}

/** The fields of a trusted comment: `key:value`, separated by tabs. */
function fieldsOf(trustedComment) {
  return trustedComment.split("\t");
}

/**
 * Checks a signature (the text of a `.sig` file) against the data of the
 * file, the public key and the version. Returns the trusted comment.
 */
export function verifySignature({ data, signature, publicKey, version, name = "the file" }) {
  checkVersion(version);
  const lines = linesOf(signature, `the signature of ${name}`);
  if (
    lines.length !== 4 ||
    !lines[0].startsWith("untrusted comment:") ||
    !lines[2].startsWith("trusted comment: ")
  ) {
    refuse(`the signature of ${name} is not a minisign signature`);
  }
  const first = decodeBase64(lines[1], `the signature of ${name}`);
  const global = decodeBase64(lines[3], `the global signature of ${name}`);
  if (first.length !== 74 || global.length !== 64) {
    refuse(`the signature of ${name} is not a minisign Ed25519 signature`);
  }
  const algorithm = first.subarray(0, 2).toString("latin1");
  if (algorithm !== "ED") {
    refuse(
      `the signature of ${name} has the algorithm ${JSON.stringify(algorithm)}, not the prehashed "ED" of the Tauri CLI`,
    );
  }
  const keyId = first.subarray(2, 10).toString("hex").toUpperCase();
  if (keyId !== publicKey.keyId) {
    refuse(
      `the signature of ${name} was made with another key (key ID ${keyId}, not ${publicKey.keyId})`,
    );
  }
  const signatureBytes = first.subarray(10);
  const hash = createHash("blake2b512").update(data).digest();
  if (!cryptoVerify(null, hash, publicKey.key, signatureBytes)) {
    refuse(`the signature of ${name} does not match the file and the key`);
  }
  const trusted = lines[2].slice("trusted comment: ".length);
  const signed = Buffer.concat([signatureBytes, Buffer.from(trusted, "utf8")]);
  if (!cryptoVerify(null, signed, publicKey.key, global)) {
    refuse(`the trusted comment of the signature of ${name} does not match its global signature`);
  }
  const versions = fieldsOf(trusted)
    .filter((field) => field.startsWith("version:"))
    .map((field) => field.slice("version:".length));
  if (versions.length === 0) {
    refuse(`the signature of ${name} has no version (sign with --app-version)`);
  }
  if (versions.length > 1) {
    refuse(`the signature of ${name} has more than one version`);
  }
  if (versions[0] !== version) {
    refuse(`the signature of ${name} is for the version ${versions[0]}, not ${version}`);
  }
  return trusted;
}

function exactKeys(value, keys, what) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    refuse(`${what} is not an object`);
  }
  const found = Object.keys(value).sort();
  const expected = [...keys].sort();
  if (found.length !== expected.length || found.some((key, index) => key !== expected[index])) {
    refuse(
      `${what} must have exactly the keys ${expected.join(", ")}. It has: ${found.join(", ")}`,
    );
  }
}

function readText(path, what) {
  if (!existsSync(path)) {
    refuse(`${what} ${path} does not exist`);
  }
  return readFileSync(path, "utf8");
}

function readBytes(path, what) {
  if (!existsSync(path)) {
    refuse(`${what} ${path} does not exist`);
  }
  return readFileSync(path);
}

/**
 * The text of a `.sig` file, as `latest.json` holds it: the file as the Tauri
 * CLI writes it, one line of base64 with no line end.
 */
export function readSignatureFile(path) {
  const text = readText(path, "the signature file");
  if (text.length === 0) {
    refuse(`the signature file ${path} is empty`);
  }
  if (!SINGLE_LINE_BASE64.test(text)) {
    refuse(`the signature file ${path} is not one line of base64 with no space and no line end`);
  }
  return text;
}

/**
 * Checks the three update files of a folder and their `.sig` files.
 * Returns the file name of each key.
 */
export function checkUpdateFiles({ dir, version, publicKey }) {
  const names = updateFileNames(version);
  for (const name of Object.values(names)) {
    const file = join(dir, name);
    if (!existsSync(file)) {
      refuse(`the update file ${name} is not in ${dir}`);
    }
    verifySignature({
      data: readBytes(file, "the update file"),
      signature: readSignatureFile(`${file}.sig`),
      publicKey,
      version,
      name,
    });
  }
  return names;
}

/**
 * Checks `latest.json` (section 10.4): its keys, the version, the notes, the
 * date, exactly the three keys of the platforms, the URL of each file (this
 * repository, this tag, the right name), and that each signature is the text
 * of its `.sig` file and is good for the file, the key and the version.
 */
export function checkLatestJson({ latest, dir, version, publicKey, notes }) {
  exactKeys(latest, LATEST_KEYS, "latest.json");
  if (latest.version !== version) {
    refuse(`latest.json has the version ${JSON.stringify(latest.version)}, not ${version}`);
  }
  const text = checkNotesText(latest.notes);
  if (text !== latest.notes) {
    refuse("the notes of latest.json have a line end of Windows, or a space at the start or end");
  }
  if (notes !== undefined && latest.notes !== checkNotesText(notes)) {
    refuse("the notes of latest.json differ from the notes file");
  }
  if (
    typeof latest.pub_date !== "string" ||
    !PUB_DATE.test(latest.pub_date) ||
    Number.isNaN(Date.parse(latest.pub_date))
  ) {
    refuse(`latest.json has the date ${JSON.stringify(latest.pub_date)}, not a UTC time`);
  }
  const names = updateFileNames(version);
  exactKeys(latest.platforms, Object.keys(names), "the platforms of latest.json");
  for (const [key, name] of Object.entries(names)) {
    const entry = latest.platforms[key];
    exactKeys(entry, PLATFORM_ENTRY_KEYS, `the platform ${key} of latest.json`);
    const url = updateFileUrl(version, name);
    if (entry.url !== url) {
      refuse(`the platform ${key} of latest.json has the URL ${entry.url}, not ${url}`);
    }
    const file = join(dir, name);
    if (entry.signature !== readSignatureFile(`${file}.sig`)) {
      refuse(`the signature of the platform ${key} of latest.json differs from ${name}.sig`);
    }
  }
  checkUpdateFiles({ dir, version, publicKey });
}

function versionCore(version) {
  return VERSION_PATTERN.exec(checkVersion(version)).slice(1, 4).map(Number);
}

function atLeast(version, minimum) {
  const core = versionCore(version);
  for (let index = 0; index < 3; index += 1) {
    if (core[index] !== minimum[index]) {
      return core[index] > minimum[index];
    }
  }
  return true;
}

/** Both spellings that the plugin reads (a serde alias). */
const DOWNGRADE_KEYS = ["allowDowngrades", "allow-downgrades"];

function dangerousKeys(value, path) {
  if (value === null || typeof value !== "object") {
    return [];
  }
  return Object.entries(value).flatMap(([key, inner]) => {
    const here = `${path}.${key}`;
    const own = /^dangerous/i.test(key) || DOWNGRADE_KEYS.includes(key) ? [here] : [];
    return [...own, ...dangerousKeys(inner, here)];
  });
}

/**
 * The updater configuration of a release from a tag (section 10.1). Returns
 * "configured" when `plugins.updater` exists and is safe, and its public key
 * equals UPDATER_PUBKEY. Returns "absent" when it does not exist and the
 * version is below 0.2.0. Refuses each other case. A pre-release counts as
 * its version: 0.2.0-rc.1 needs `plugins.updater`, because the proof of
 * section 12.4 updates from rc.1 to rc.2.
 */
export function checkUpdaterConfig({ config, version, expectedPubkey }) {
  checkVersion(version);
  const updater = config?.plugins?.updater;
  if (updater === undefined) {
    if (atLeast(version, FIRST_UPDATER_VERSION)) {
      refuse(
        `tauri.conf.json has no plugins.updater. A release from version ${FIRST_UPDATER_VERSION.join(".")} on needs it`,
      );
    }
    return "absent";
  }
  if (updater === null || typeof updater !== "object" || Array.isArray(updater)) {
    refuse("plugins.updater of tauri.conf.json is not an object");
  }
  if (typeof updater.pubkey !== "string") {
    refuse("plugins.updater of tauri.conf.json has no pubkey");
  }
  readPublicKey(updater.pubkey);
  const expected = expectedPubkey ?? "";
  if (expected.length === 0) {
    refuse("the repository variable UPDATER_PUBKEY is not set (section 13, step 7)");
  }
  if (!SINGLE_LINE_BASE64.test(expected)) {
    refuse(
      "the repository variable UPDATER_PUBKEY is not one line of base64 with no space and no line end",
    );
  }
  if (updater.pubkey !== expected) {
    refuse(
      "plugins.updater.pubkey of tauri.conf.json differs from the repository variable UPDATER_PUBKEY",
    );
  }
  if ("require-signed-version" in updater) {
    refuse("write requireSignedVersion in plugins.updater, not require-signed-version");
  }
  if (updater.requireSignedVersion !== true) {
    refuse("plugins.updater.requireSignedVersion of tauri.conf.json is not true");
  }
  const dangerous = dangerousKeys(updater, "plugins.updater");
  if (dangerous.length > 0) {
    refuse(`tauri.conf.json has keys that weaken the updater: ${dangerous.join(", ")}`);
  }
  const endpoints = updater.endpoints;
  if (!Array.isArray(endpoints) || endpoints.length !== 1 || endpoints[0] !== ENDPOINT) {
    refuse(`plugins.updater.endpoints of tauri.conf.json must be exactly ["${ENDPOINT}"]`);
  }
  return "configured";
}

function readJson(path, what) {
  try {
    return JSON.parse(readText(path, what));
  } catch (error) {
    if (error instanceof UpdateFileError) {
      throw error;
    }
    return refuse(`${what} ${path} is not JSON: ${error.message}`);
  }
}

function publicKeyFrom(values) {
  if (values.pubkey !== undefined) {
    // The file of `tauri signer generate` has no line end. A copy of it can
    // have one at its end: only that one goes. The key itself stays strict.
    const text = readText(values.pubkey, "the public key file").replace(/\r?\n$/, "");
    return readPublicKey(text);
  }
  const configPath = values.config ?? DEFAULT_CONFIG;
  const pubkey = readJson(configPath, "the configuration").plugins?.updater?.pubkey;
  if (typeof pubkey !== "string") {
    refuse(`${configPath} has no plugins.updater.pubkey. Give --pubkey <file>`);
  }
  return readPublicKey(pubkey);
}

/** The command line. Returns the exit code. */
export function main(args, { env = process.env, stdout = console.log } = {}) {
  const log = (line) => console.error(`verify-update-files: ${line}`);
  try {
    const { values } = parseArgs({
      args,
      strict: true,
      allowPositionals: false,
      options: {
        "check-config": { type: "boolean" },
        config: { type: "string" },
        dir: { type: "string" },
        file: { type: "string" },
        latest: { type: "string" },
        notes: { type: "string" },
        pubkey: { type: "string" },
        signature: { type: "string" },
        version: { type: "string" },
      },
    });
    if (values.version === undefined) {
      refuse("give --version <version>");
    }
    const version = checkVersion(values.version);
    if (values["check-config"]) {
      const configPath = values.config ?? DEFAULT_CONFIG;
      const state = checkUpdaterConfig({
        config: readJson(configPath, "the configuration"),
        version,
        expectedPubkey: env.UPDATER_PUBKEY,
      });
      log(
        state === "configured"
          ? "plugins.updater is set, and its public key equals UPDATER_PUBKEY"
          : `plugins.updater is not set. Version ${version} gets no update signature`,
      );
      stdout(state);
      return 0;
    }
    const publicKey = publicKeyFrom(values);
    if (values.file !== undefined) {
      const file = resolve(values.file);
      verifySignature({
        data: readBytes(file, "the file"),
        signature: readSignatureFile(values.signature ?? `${file}.sig`),
        publicKey,
        version,
        name: basename(file),
      });
      log(
        `the signature is good: ${basename(file)}, version ${version}, key ID ${publicKey.keyId}`,
      );
      return 0;
    }
    if (values.dir === undefined || values.latest === undefined) {
      refuse("give --file <file>, or --dir <folder> and --latest <latest.json>");
    }
    const dir = resolve(values.dir);
    if (!existsSync(dir)) {
      refuse(`the folder ${dir} does not exist`);
    }
    checkLatestJson({
      latest: readJson(values.latest, "latest.json"),
      dir,
      version,
      publicKey,
      notes: values.notes === undefined ? undefined : readText(values.notes, "the notes file"),
    });
    const names = Object.values(updateFileNames(version));
    log(`latest.json and the signatures are good: version ${version}, key ID ${publicKey.keyId}`);
    for (const name of names) {
      log(`  ${name}`);
    }
    const others = readdirSync(dir).filter(
      (name) => !names.includes(name) && !names.map((n) => `${n}.sig`).includes(name),
    );
    if (others.length > 0) {
      log(`other files in the folder (not checked): ${others.join(", ")}`);
    }
    return 0;
  } catch (error) {
    if (error instanceof UpdateFileError || error?.code?.startsWith?.("ERR_PARSE_ARGS")) {
      log(`FAIL: ${error.message}`);
      return 1;
    }
    throw error;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  process.exitCode = main(process.argv.slice(2));
}
