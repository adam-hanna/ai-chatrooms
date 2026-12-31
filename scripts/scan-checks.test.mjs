// The checks of the camera scan of Android (mobile/scripts/scan-checks.mjs,
// #647) on recorded text: the classpath check fails on each library of
// Google Play services and ML Kit that the barcode plugin brought, and the
// test check fails on a report with a failure or a missing test.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, test } from "vitest";
import {
  DECODER,
  FORBIDDEN_GROUPS,
  librariesOf,
  librariesVerdict,
  ruleProblems,
  TEST_CLASS,
  TESTS,
  testVerdict,
} from "../mobile/scripts/scan-checks.mjs";
import { coordinatesOf, readLibraries } from "./android-libraries.mjs";

// The form of `gradle -q :app:dependencies --configuration
// universalReleaseRuntimeClasspath`, cut to a few lines. The libraries of
// Google are those of the barcode plugin 2.5.3 (the list of PR #644, run
// 52964800710).
const BASE = `
------------------------------------------------------------
Project ':app'
------------------------------------------------------------

universalReleaseRuntimeClasspath - Resolved configuration for runtime for variant: universalRelease
+--- androidx.lifecycle:lifecycle-process:2.10.0
|    +--- androidx.annotation:annotation:1.2.0 -> 1.9.1
|    |    \\--- androidx.annotation:annotation-jvm:1.9.1
|    |         \\--- org.jetbrains.kotlin:kotlin-stdlib:1.9.24 -> 2.2.10
|    |              \\--- org.jetbrains:annotations:13.0 -> 23.0.0
|    +--- androidx.lifecycle:lifecycle-runtime:2.10.0
|    \\--- androidx.startup:startup-runtime:1.1.1
+--- project :tauri-android
|    +--- androidx.core:core-ktx:1.9.0 -> 1.13.1
|    |    \\--- androidx.core:core:1.13.1
|    +--- androidx.appcompat:appcompat:1.6.0 -> 1.7.1
|    |    +--- androidx.activity:activity:1.8.0 -> 1.10.1
|    |    +--- androidx.appcompat:appcompat-resources:1.7.1
|    |    \\--- androidx.fragment:fragment:1.5.4
|    +--- androidx.webkit:webkit:1.14.0
|    \\--- com.fasterxml.jackson.core:jackson-databind:2.15.3
|         +--- com.fasterxml.jackson.core:jackson-annotations:2.15.3
|         \\--- com.fasterxml.jackson.core:jackson-core:2.15.3
+--- project :tauri-plugin-biometric
|    \\--- androidx.biometric:biometric:1.1.0
+--- androidx.camera:camera-core:1.5.1
|    +--- androidx.concurrent:concurrent-futures:1.1.0
|    \\--- com.google.guava:listenablefuture:1.0
+--- androidx.camera:camera-camera2:1.5.1
+--- androidx.camera:camera-lifecycle:1.5.1
+--- androidx.camera:camera-view:1.5.1 (*)
`;

const BARCODE_PLUGIN = `+--- project :tauri-plugin-barcode-scanner
|    +--- com.google.android.material:material:1.7.0 -> 1.12.0
|    \\--- com.google.android.gms:play-services-mlkit-barcode-scanning:18.1.0
|         +--- com.google.android.datatransport:transport-api:2.2.1
|         +--- com.google.android.datatransport:transport-backend-cct:2.3.3
|         +--- com.google.android.gms:play-services-base:18.1.0
|         +--- com.google.android.gms:play-services-basement:18.1.0
|         +--- com.google.android.gms:play-services-tasks:18.0.2
|         +--- com.google.android.odml:image:1.0.0-beta1
|         +--- com.google.firebase:firebase-components:16.1.0
|         +--- com.google.mlkit:barcode-scanning-common:17.0.0
|         +--- com.google.mlkit:common:18.5.0
|         +--- com.google.mlkit:vision-common:17.2.0
|         \\--- com.google.mlkit:vision-interfaces:16.1.0
`;

const SCAN_PLUGIN = `+--- project :tauri-plugin-aichatrooms-scan
|    \\--- com.google.zxing:core:3.5.3
\\--- androidx.profileinstaller:profileinstaller:1.4.0
`;

describe("the classpath check", () => {
  test("the classpath of the scan plugin passes and names ZXing core", () => {
    const { libraries, problems } = librariesVerdict(BASE + SCAN_PLUGIN);
    expect(problems).toEqual([]);
    expect(libraries).toContain("com.google.zxing:core:3.5.3");
    // The selected version, not the declared one; no project lines.
    expect(libraries).toContain("androidx.core:core-ktx:1.13.1");
    expect(libraries).toContain("androidx.camera:camera-view:1.5.1");
    expect(libraries.some((library) => library.includes("project"))).toBe(false);
  });

  test("the classpath of the barcode plugin fails on each library of Google", () => {
    const { problems } = librariesVerdict(BASE + BARCODE_PLUGIN + SCAN_PLUGIN);
    expect(problems).toHaveLength(12);
    for (const group of FORBIDDEN_GROUPS) {
      expect(
        problems.some((problem) => problem.includes(`(${group})`)),
        group,
      ).toBe(true);
    }
    // material is a library of Google under Apache-2.0, not of Google Play services.
    expect(problems.join("\n")).not.toContain("material");
  });

  test("one library of Google Play services alone fails, also in a group under it", () => {
    for (const line of [
      "+--- com.google.android.gms:play-services-basement:18.1.0\n",
      "+--- com.google.mlkit.vision:anything:1.0\n",
      "|    \\--- com.google.firebase:firebase-encoders:16.1.0\n",
    ]) {
      expect(librariesVerdict(BASE + line + SCAN_PLUGIN).problems, line).toHaveLength(1);
    }
    // A group that only starts with the same letters is not a match.
    expect(
      librariesVerdict(`${BASE}+--- com.google.mlkitx:other:1.0\n${SCAN_PLUGIN}`).problems,
    ).toEqual([]);
  });

  test("no ZXing core, or an output that is not a classpath, fails", () => {
    expect(librariesVerdict(BASE).problems).toEqual([
      "com.google.zxing:core is not on the classpath: the scan plugin has no decoder",
    ]);
    expect(librariesVerdict("").problems).toHaveLength(2);
    expect(librariesVerdict("BUILD SUCCESSFUL\n").problems[0]).toMatch(/0 libraries/);
  });

  test("librariesOf reads the forms of the Gradle tree", () => {
    expect(
      librariesOf(
        [
          "+--- a.b:c:1.0",
          "|    +--- a.b:d:1.0 -> 2.0 (*)",
          "|    \\--- a.b:e -> 3.0",
          "+--- project :x",
          "\\--- a.b:c:1.0 (c)",
        ].join("\n"),
      ),
    ).toEqual(["a.b:c:1.0", "a.b:d:2.0", "a.b:e:3.0"]);
  });
});

/** A JUnit XML report of Gradle with the tests `names`. */
function report({ names = TESTS, failures = 0, errors = 0, skipped = 0, suite = TEST_CLASS } = {}) {
  const cases = names
    .map((name) => `  <testcase name="${name}" classname="${suite}" time="0.2"/>`)
    .join("\n");
  return `<?xml version="1.0" encoding="UTF-8"?>
<testsuite name="${suite}" tests="${names.length}" skipped="${skipped}" failures="${failures}" errors="${errors}" timestamp="2026-12-31T12:00:00" hostname="runner" time="1.0">
  <properties/>
${cases}
  <system-out><![CDATA[]]></system-out>
  <system-err><![CDATA[]]></system-err>
</testsuite>
`;
}

describe("the decoder test check", () => {
  test("a report with each test and no failure passes", () => {
    expect(testVerdict([report()])).toEqual([]);
  });

  test("no report, a failure, a skipped test or a missing test fails", () => {
    expect(testVerdict([])).toHaveLength(1);
    expect(testVerdict([report({ suite: "other.Test" })])).toHaveLength(1);
    expect(testVerdict([report({ failures: 1 })])).toEqual([`${TEST_CLASS}: failures=1`]);
    expect(testVerdict([report({ errors: 2 })])).toEqual([`${TEST_CLASS}: errors=2`]);
    expect(testVerdict([report({ skipped: 1 })])).toEqual([`${TEST_CLASS}: skipped=1`]);
    expect(testVerdict([report({ names: TESTS.slice(1) })])).toEqual([
      `${TEST_CLASS}.${TESTS[0]} is not in the report`,
    ]);
  });
});

describe("the reviewed list of the Android libraries agrees with the rule (#611, #647)", () => {
  const reviewed = readLibraries();
  const coordinates = reviewed.libraries.map(coordinatesOf);

  test("no reviewed library is of a forbidden group, and the decoder is in the list", () => {
    expect(ruleProblems(coordinates)).toEqual([]);
    // The rule finds a library of a forbidden group that a person adds to the list.
    expect(
      ruleProblems([...coordinates, "com.google.android.gms:play-services-base:18.1.0"]),
    ).toEqual([
      "com.google.android.gms:play-services-base:18.1.0 is a library of Google (com.google.android.gms): the .apk must not hold it (#647)",
    ]);
  });

  test("the reviewed decoder is the version of the Gradle file of the scan plugin", () => {
    const gradle = readFileSync(
      join(import.meta.dirname, "..", "mobile", "plugins", "scan", "android", "build.gradle.kts"),
      "utf8",
    );
    const declared = /implementation\("com\.google\.zxing:core:([^"]+)"\)/.exec(gradle)?.[1];
    expect(declared).toBeDefined();
    expect(coordinates.filter((each) => each.startsWith(`${DECODER}:`))).toEqual([
      `${DECODER}:${declared}`,
    ]);
  });
});
