// Writes `latest.json`, the file that an installed app reads to find an
// update (docs/design-updater.md, sections 10.1 and 10.4).
//
// It uses no key: it copies the text of each `.sig` file. The job `verify` of
// release.yml then checks the result with scripts/verify-update-files.mjs.
//
// Usage:
//
//   node scripts/write-latest-json.mjs --version <version> --notes <file> \
//     --dir <folder> --out <latest.json> [--date <YYYY-MM-DDTHH:MM:SSZ>]
//     <folder> holds the `.sig` file of each of the three update files.
//     The date is the time of the run when `--date` is not given.
//
//   node scripts/write-latest-json.mjs --check-notes <file>
//     Checks only the notes (the job `version`).
//
// The notes are `docs/releases/<version>.md`: plain text, at most 600
// characters, with no link (sections 10.1 and 11, T2).

import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import {
  checkNotesText,
  checkVersion,
  readSignatureFile,
  UpdateFileError,
  updateFileNames,
  updateFileUrl,
} from "./verify-update-files.mjs";

const PUB_DATE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/;

function refuse(message) {
  throw new UpdateFileError(message);
}

function readNotes(path) {
  if (!existsSync(path)) {
    refuse(`the notes file ${path} does not exist (docs/releases/<version>.md)`);
  }
  return checkNotesText(readFileSync(path, "utf8"));
}

/** The time of now, in the form of `pub_date`: UTC, with no fraction of a second. */
export function pubDateNow(now = new Date()) {
  return now.toISOString().replace(/\.\d{3}Z$/, "Z");
}

/**
 * The content of `latest.json`. `signatures` maps each file name to the text
 * of its `.sig` file.
 */
export function latestJson({ version, notes, pubDate, signatures }) {
  checkVersion(version);
  if (!PUB_DATE.test(pubDate) || Number.isNaN(Date.parse(pubDate))) {
    refuse(`the date ${JSON.stringify(pubDate)} is not of the form YYYY-MM-DDTHH:MM:SSZ`);
  }
  const platforms = {};
  for (const [key, name] of Object.entries(updateFileNames(version))) {
    const signature = signatures[name];
    if (typeof signature !== "string" || signature.length === 0) {
      refuse(`no signature for ${name}`);
    }
    platforms[key] = { url: updateFileUrl(version, name), signature };
  }
  return { version, notes: checkNotesText(notes), pub_date: pubDate, platforms };
}

/** Reads the three `.sig` files of a folder and writes `latest.json`. */
export function writeLatestJson({ version, notesPath, dir, out, pubDate = pubDateNow() }) {
  const signatures = {};
  for (const name of Object.values(updateFileNames(version))) {
    signatures[name] = readSignatureFile(join(dir, `${name}.sig`));
  }
  const latest = latestJson({ version, notes: readNotes(notesPath), pubDate, signatures });
  writeFileSync(out, `${JSON.stringify(latest, null, 2)}\n`);
  return latest;
}

/** The command line. Returns the exit code. */
export function main(args) {
  const log = (line) => console.error(`write-latest-json: ${line}`);
  try {
    const { values } = parseArgs({
      args,
      strict: true,
      allowPositionals: false,
      options: {
        "check-notes": { type: "string" },
        date: { type: "string" },
        dir: { type: "string" },
        notes: { type: "string" },
        out: { type: "string" },
        version: { type: "string" },
      },
    });
    if (values["check-notes"] !== undefined) {
      const text = readNotes(resolve(values["check-notes"]));
      log(`the notes are good: ${[...text].length} characters`);
      return 0;
    }
    for (const name of ["version", "notes", "dir", "out"]) {
      if (values[name] === undefined) {
        refuse(`give --${name}`);
      }
    }
    const latest = writeLatestJson({
      version: values.version,
      notesPath: resolve(values.notes),
      dir: resolve(values.dir),
      out: resolve(values.out),
      ...(values.date === undefined ? {} : { pubDate: values.date }),
    });
    log(`wrote ${values.out}: version ${latest.version}, ${latest.pub_date}`);
    for (const [key, entry] of Object.entries(latest.platforms)) {
      log(`  ${key}: ${entry.url}`);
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
