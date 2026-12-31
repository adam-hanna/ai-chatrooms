// @vitest-environment node
// The reviewed list of the Android libraries of the .apk (#611).

import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import {
  compareLibraries,
  coordinatesOf,
  parseLibraryList,
  readLibraries,
} from "./android-libraries.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const reviewed = {
  libraries: [
    { group: "androidx.core", name: "core", version: "1.9.0", licence: "Apache-2.0" },
    { group: "org.example", name: "lib", version: "2.0.0", licence: "MIT" },
  ],
};

describe("the Android libraries of the build and the reviewed list", () => {
  test("the same libraries pass", () => {
    expect(
      compareLibraries(["org.example:lib:2.0.0", "androidx.core:core:1.9.0"], reviewed),
    ).toEqual([]);
  });

  test("a library with no entry, or a version that Gradle resolves higher, fails", () => {
    expect(
      compareLibraries(
        ["androidx.core:core:1.13.1", "org.example:lib:2.0.0", "org.new:new:1.0"],
        reviewed,
      ),
    ).toEqual([
      "the build has androidx.core:core:1.13.1, which has no reviewed entry in scripts/notices/android-libraries.json: read its POM (licence) and its jar or aar (NOTICE), then add an entry",
      "the build has org.new:new:1.0, which has no reviewed entry in scripts/notices/android-libraries.json: read its POM (licence) and its jar or aar (NOTICE), then add an entry",
      "scripts/notices/android-libraries.json has androidx.core:core:1.9.0, which the build does not have: remove the entry",
    ]);
  });

  test("a reviewed entry that the build does not have fails", () => {
    expect(compareLibraries(["androidx.core:core:1.9.0"], reviewed)).toEqual([
      "scripts/notices/android-libraries.json has org.example:lib:2.0.0, which the build does not have: remove the entry",
    ]);
  });

  test("the list of the init script: one group:name:version on each line", () => {
    expect(parseLibraryList("a.b:c:1.0\n\nd:e-f:2.0-rc1\n")).toEqual([
      "a.b:c:1.0",
      "d:e-f:2.0-rc1",
    ]);
    expect(() => parseLibraryList("a.b:c\n")).toThrow(/is not group:name:version/);
    expect(() => parseLibraryList("project :app\n")).toThrow(/is not group:name:version/);
    expect(coordinatesOf(reviewed.libraries[0])).toBe("androidx.core:core:1.9.0");
  });

  test("the command line: 0 on the reviewed list, 1 on a difference, 2 on a usage error", () => {
    const script = join(root, "scripts", "android-libraries.mjs");
    const dir = mkdtempSync(join(tmpdir(), "aichatrooms-android-libraries-"));
    try {
      const list = join(dir, "android-libraries.txt");
      const libraries = readLibraries().libraries.map(coordinatesOf);
      writeFileSync(list, `${libraries.join("\n")}\n`);
      const pass = spawnSync("node", [script, "--check", list], { encoding: "utf8" });
      expect(pass.status, pass.stderr).toBe(0);
      expect(pass.stdout).toContain(`the ${libraries.length} libraries of the build`);
      writeFileSync(list, `${[...libraries, "org.new:new:1.0"].join("\n")}\n`);
      const fail = spawnSync("node", [script, "--check", list], { encoding: "utf8" });
      expect(fail.status).toBe(1);
      expect(fail.stderr).toContain("android-libraries: FAIL: the build has org.new:new:1.0");
      expect(spawnSync("node", [script], { encoding: "utf8" }).status).toBe(2);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the init script writes the resolved release classpath and runs the check before preBuild", () => {
    const text = readFileSync(
      join(root, "mobile", "scripts", "android-libraries.init.gradle"),
      "utf8",
    );
    expect(text).toContain('findByName("universalReleaseRuntimeClasspath")');
    // The versions that Gradle selected, not the declared ones.
    expect(text).toContain("incoming.resolutionResult.rootComponent");
    expect(text).toContain("queue.add(dependency.selected)");
    expect(text).toContain("ModuleComponentIdentifier");
    expect(text).toContain('new ProcessBuilder(["node", script, "--check", out])');
    expect(text).toMatch(
      /if \(process\.waitFor\(\) != 0\) \{\n\s+throw new GradleException\([^\n]*\+ output\)/,
    );
    // The output of the check is read, not lost in the daemon.
    expect(text).toContain(".redirectErrorStream(true).start()");
    expect(text).toContain('app.tasks.named("preBuild").configure { dependsOn(task) }');
    expect(text).toContain('"scripts/android-libraries.mjs"');
    expect(text).toContain('"mobile/src-tauri/target/android-libraries.txt"');
    // A local .jar or .aar is no component of the resolution result: each one
    // of each project fails the build (review of PR #644, round 2).
    expect(text).toContain("g.rootProject.allprojects.each");
    expect(text).toContain("withType(org.gradle.api.artifacts.FileCollectionDependency)");
    expect(text).toContain("(implementation|api|runtimeOnly)");
    expect(text).toMatch(
      /doLast \{\n\s+if \(!fileDependencies\.isEmpty\(\)\) \{\n\s+throw new GradleException/,
    );
  });

  test("check-apk.sh needs the list of the libraries from before the .apk, and checks it", () => {
    const text = readFileSync(join(root, "mobile", "scripts", "check-apk.sh"), "utf8");
    expect(text).toContain('libraries=$(dirname "$0")/../src-tauri/target/android-libraries.txt');
    expect(text).toContain('if [ ! -s "$libraries" ] || [ "$libraries" -nt "$apk" ]; then');
    expect(text).toMatch(
      /\nnode "\$\(dirname "\$0"\)\/\.\.\/\.\.\/scripts\/android-libraries\.mjs" --check "\$libraries"\n/,
    );
  });
});
