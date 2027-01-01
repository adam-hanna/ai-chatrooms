// The checks of the camera scan of Android (docs/design-phone.md, sections
// 8.1 and 24; #647). The Android release builds of mobile.yml (job
// `android_release`) and release.yml (job `android`) run both after
// `tauri android build`, in the Gradle project that the build made:
//
//   node mobile/scripts/scan-checks.mjs libraries <gen/android folder>
//   node mobile/scripts/scan-checks.mjs decoder-test <gen/android folder>
//
// `libraries` prints the resolved release runtime classpath of the app
// (`:app:dependencies --configuration universalReleaseRuntimeClasspath`) and
// fails when it holds a library of Google Play services, ML Kit or their
// transport of data to Google, or does not hold ZXing core. So the release
// build stops when such a library comes back, also through another plugin.
//
// The release build also compares the same classpath with the reviewed list
// scripts/notices/android-libraries.json (#611: the init script
// mobile/scripts/android-libraries.init.gradle, and check-apk.sh). That list
// is for the licence notices: it names each library and version, and a
// person adds an entry after a review of its licence. This check is the rule
// of the owner (31 December 2026): it names the forbidden groups, so a
// library of such a group fails here also when a person adds it to the
// list. scripts/scan-checks.test.mjs checks that the list agrees with this
// rule.
//
// `decoder-test` runs the JVM unit test of the decoder of the scan plugin
// (mobile/plugins/scan/android/src/test/) and fails unless its report shows
// each test, with no failure and no skipped test. The Android Gradle plugin 9
// makes the unit test task only for the debug build type of a library
// (run 52976142366 found no `testReleaseUnitTest`); the decoder is the same
// code in both build types.
//
// The verdicts are plain functions, so that scripts/scan-checks.test.mjs
// runs them on recorded text.

import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

/**
 * The groups of the libraries of Google Play services, ML Kit and the
 * transport of their diagnostic data to Google (the libraries that
 * `tauri-plugin-barcode-scanner` 2.5.3 brought on Android). A group matches
 * itself and each group under it.
 */
export const FORBIDDEN_GROUPS = [
  "com.google.android.gms",
  "com.google.mlkit",
  "com.google.android.odml",
  "com.google.android.datatransport",
  "com.google.firebase",
];

/** The decoder of the scan: it must be on the classpath. */
export const DECODER = "com.google.zxing:core";

/** The Gradle project of the scan plugin (the name that tauri-build gives it). */
export const PLUGIN_PROJECT = ":tauri-plugin-aichatrooms-scan";

/** The test class of the decoder and its tests. */
export const TEST_CLASS = "dev.aichatrooms.scan.QrDecoderTest";
export const TESTS = [
  "readsTheCodeAtEachRotationWithALongerRowStride",
  "readsTheCodeWhenTheRowStrideIsTheWidth",
  "aFrameWithNoCodeGivesNothingAndTheNextFrameIsRead",
  "theRowStrideMattersForTheFramesOfTheTest",
  "readsAnInvertedCodeOnEachFourthFrame",
  "theCopyOfAFrameIsClearedAfterItsDecodeAndReleasedAtTheEnd",
  "onlyAPrintableAsciiTextGoesToTheApp",
];

/** A classpath with fewer libraries is not a real output of Gradle. */
const MIN_LIBRARIES = 20;

/**
 * The Maven libraries of the output of `gradle :app:dependencies` for one
 * configuration, as `group:name:version` with the version that Gradle
 * selected, sorted and with no repeat.
 */
export function librariesOf(text) {
  const found = new Set();
  for (const line of text.split(/\r?\n/)) {
    const at = line.indexOf("--- ");
    if (at < 0) continue;
    const item = line.slice(at + 4).trim();
    if (item.startsWith("project ")) continue;
    const match = /^([\w.-]+):([\w.-]+)(?::([\w.+-]+))?(?:\s*->\s*([\w.+-]+))?/.exec(item);
    if (match === null) continue;
    const [, group, name, declared, selected] = match;
    found.add(`${group}:${name}:${selected ?? declared ?? ""}`);
  }
  return [...found].sort();
}

/** The problems of the classpath text (empty when it passes) and its libraries. */
export function librariesVerdict(text) {
  const libraries = librariesOf(text);
  const problems = [];
  if (libraries.length < MIN_LIBRARIES) {
    problems.push(
      `the classpath has ${libraries.length} libraries: not the output of Gradle for universalReleaseRuntimeClasspath`,
    );
  }
  problems.push(...ruleProblems(libraries));
  return { libraries, problems };
}

/**
 * The problems of a list of libraries (`group:name:version`) under the rule
 * of the owner: no library of a forbidden group, and the decoder.
 */
export function ruleProblems(libraries) {
  const problems = [];
  for (const library of libraries) {
    const group = library.split(":")[0];
    const forbidden = FORBIDDEN_GROUPS.find((one) => group === one || group.startsWith(`${one}.`));
    if (forbidden !== undefined) {
      problems.push(`${library} is a library of Google (${forbidden}): the .apk must not hold it (#647)`);
    }
  }
  if (!libraries.some((library) => library.startsWith(`${DECODER}:`))) {
    problems.push(`${DECODER} is not on the classpath: the scan plugin has no decoder`);
  }
  return problems;
}

/** The value of the attribute `name` in the tag text `tag`, or undefined. */
function attribute(tag, name) {
  const match = new RegExp(`\\s${name}="([^"]*)"`).exec(tag);
  return match === null ? undefined : match[1];
}

/** The problems of the JUnit XML reports `texts` of the decoder test (empty when it passes). */
export function testVerdict(texts) {
  const problems = [];
  const suites = texts
    .map((text) => /<testsuite\b[^>]*>/.exec(text))
    .filter((match) => match !== null)
    .map((match) => match[0])
    .filter((tag) => attribute(tag, "name") === TEST_CLASS);
  if (suites.length !== 1) {
    problems.push(`${suites.length} reports of ${TEST_CLASS}: the test did not run`);
    return problems;
  }
  const report = texts.find((text) => text.includes(`name="${TEST_CLASS}"`)) ?? "";
  for (const key of ["failures", "errors", "skipped"]) {
    const value = Number(attribute(suites[0], key) ?? "NaN");
    if (value !== 0) problems.push(`${TEST_CLASS}: ${key}=${attribute(suites[0], key)}`);
  }
  for (const test of TESTS) {
    if (!new RegExp(`<testcase\\b[^>]*\\sname="${test}"`).test(report)) {
      problems.push(`${TEST_CLASS}.${test} is not in the report`);
    }
  }
  return problems;
}

/** Runs Gradle in the project `project`. Exits when Gradle fails. */
function gradle(project, args, capture) {
  const result = spawnSync(join(project, "gradlew"), ["-p", project, "--console=plain", ...args], {
    encoding: "utf8",
    stdio: capture ? ["ignore", "pipe", "inherit"] : "inherit",
    maxBuffer: 64 * 1024 * 1024,
  });
  if (result.status !== 0) {
    console.error(`scan-checks: gradle ${args.join(" ")} exited ${result.status ?? result.signal}`);
    process.exit(1);
  }
  return result.stdout ?? "";
}

function finish(name, problems) {
  for (const problem of problems) console.error(`scan-checks: FAIL ${name}: ${problem}`);
  if (problems.length > 0) process.exit(1);
  console.log(`scan-checks: PASS ${name}`);
}

export function main(argv) {
  const [command, folder] = argv;
  if (folder === undefined || !["libraries", "decoder-test"].includes(command)) {
    console.error("usage: scan-checks.mjs <libraries|decoder-test> <gen/android folder>");
    process.exit(2);
  }
  const project = resolve(folder);
  if (command === "libraries") {
    const text = gradle(
      project,
      ["--quiet", ":app:dependencies", "--configuration", "universalReleaseRuntimeClasspath"],
      true,
    );
    const { libraries, problems } = librariesVerdict(text);
    console.log(`scan-checks: the release runtime classpath of the app (${libraries.length} libraries):`);
    for (const library of libraries) console.log(`  ${library}`);
    finish("libraries", problems);
    return;
  }
  gradle(project, [`${PLUGIN_PROJECT}:testDebugUnitTest`], false);
  const reports = resolve(
    project,
    "../../../plugins/scan/android/build/test-results/testDebugUnitTest",
  );
  const texts = existsSync(reports)
    ? readdirSync(reports)
        .filter((name) => name.endsWith(".xml"))
        .map((name) => readFileSync(join(reports, name), "utf8"))
    : [];
  const problems = testVerdict(texts);
  if (problems.length === 0) console.log(`scan-checks: ${TESTS.length} tests of ${TEST_CLASS} passed`);
  finish("decoder-test", problems);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  main(process.argv.slice(2));
}
