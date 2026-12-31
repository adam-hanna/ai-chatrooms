// @vitest-environment node
// The camera scan of the iPhone app in the scripts of mobile.yml and
// release.yml (#613; docs/design-phone.md, sections 8.1, 20.2 and 24):
// - mobile/scripts/check-ipa.sh and the camera text. iOS stops the app at the
//   camera scan when its Info.plist has no NSCameraUsageDescription, so the
//   check of the .ipa fails without it.
// - mobile/scripts/launch-ios.sh and the scan probe of the phone Rust.

import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import { INPUTS_LINE, inputsHash } from "./third-party-notices.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const script = join(root, "mobile", "scripts", "check-ipa.sh");
const iosPlist = readFileSync(join(root, "mobile", "src-tauri", "Info.ios.plist"), "utf8");

/** The string after `<key>name</key>` in a plist, or undefined. */
function plistString(text, name) {
  return new RegExp(`<key>${name}</key>\\s*<string>([^<]*)</string>`).exec(text)?.[1];
}

const cameraText = plistString(iosPlist, "NSCameraUsageDescription");
const rust = ["camera.rs", "scan.rs"]
  .map((file) => readFileSync(join(root, "mobile", "src-tauri", "src", file), "utf8"))
  .join("\n");

/** The value of the `&str` constant `name` of camera.rs or scan.rs. */
function rustConstant(name) {
  return new RegExp(`pub const ${name}: &str =\\s*"([^"]*)";`).exec(rust)?.[1];
}

describe("the scan probe of the simulator run", () => {
  const launch = readFileSync(join(root, "mobile", "scripts", "launch-ios.sh"), "utf8");

  test("launch-ios.sh grants the camera, sets the variable and waits for the answer", () => {
    const variable = rustConstant("PROBE_VARIABLE");
    const noCode = rustConstant("NO_CODE");
    expect(variable).toBe("AICHATROOMS_SCAN_PROBE");
    expect(noCode).toContain("Type the code");
    expect(launch).toContain('xcrun simctl privacy "$device" grant camera "$bundle"\n');
    expect(launch).toContain(`SIMCTL_CHILD_${variable}=1 xcrun simctl launch`);
    expect(launch).toContain(`probe_end="phone: scan probe: unavailable: ${noCode}"\n`);
    // The whole line: from the file of the app, else from the system log.
    const file = rustConstant("PROBE_FILE");
    expect(launch).toContain(`-name ${file} -type f`);
    expect(launch).toContain('grep -qxF -- "$probe_end" "$probe_file"; then');
    expect(launch).toContain('elif ! grep -qF -- "$probe_end" "$log"; then');
    expect(rust).toContain('std::fs::write(&file, format!("{line}\\n"))');
    expect(launch.indexOf("grant camera")).toBeLessThan(launch.indexOf("xcrun simctl launch"));
  });

  test("the record of the camera question comes after each proof and fails nothing", () => {
    const proofs = launch.indexOf('echo "launch-ios: the app runs with the mock computer');
    const record = launch.slice(launch.indexOf("record_question() {"));
    expect(proofs).toBeGreaterThan(0);
    expect(launch.indexOf("record_question() {")).toBeGreaterThan(proofs);
    expect(record).toContain('xcrun simctl privacy "$device" reset camera "$bundle" || return 0');
    expect(record.trimEnd().endsWith("record_question")).toBe(true);
    // Each command of the record that can fail has its own way out.
    const body = record.slice(0, record.indexOf("\n}\n"));
    for (const line of body.split("\n").filter((line) => /xcrun|swift |cat |grep /.test(line))) {
      expect(line, line).toMatch(/\|\| (return 0|true|echo .*)$/);
    }
  });
});

describe("the camera text of the iPhone app", () => {
  test("Info.ios.plist says that the camera reads only the pairing code", () => {
    expect(cameraText).toBe(
      "AI Chatrooms uses the camera only to read the pairing code that your computer shows.",
    );
  });

  test("check-ipa.sh compares the camera text of the app with Info.ios.plist", () => {
    const text = readFileSync(script, "utf8");
    expect(text).toContain(
      `camera_text=$(/usr/libexec/PlistBuddy -c 'Print :NSCameraUsageDescription' "$here/../src-tauri/Info.ios.plist")`,
    );
    expect(text).toContain(`if [ -z "$camera_text" ] || [ "$camera" != "$camera_text" ]; then`);
  });
});

/** An Info.plist of the app, with the camera text `camera` (none when undefined). */
function appPlist(camera) {
  const entry =
    camera === undefined
      ? ""
      : `  <key>NSCameraUsageDescription</key>\n  <string>${camera}</string>\n`;
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>AI Chatrooms</string>
  <key>CFBundleIdentifier</key>
  <string>dev.aichatrooms.phone</string>
  <key>CFBundleShortVersionString</key>
  <string>0.2.0</string>
  <key>CFBundleSupportedPlatforms</key>
  <array><string>iPhoneOS</string></array>
  <key>UIApplicationSceneManifest</key>
  <dict>
    <key>UIApplicationSupportsMultipleScenes</key>
    <false/>
  </dict>
${entry}</dict>
</plist>
`;
}

// The licence notices of the app (#611): check-ipa.sh also checks them, so
// the test app holds a notices file and a program with its whole text.
const NOTICES = [
  "Third-party notices of AI Chatrooms phone app 0.2.0 (Rust target aarch64-apple-ios)",
  "",
  `${INPUTS_LINE}${inputsHash()}`,
  "",
  "Rust crates in the program: 1",
  "The Rust standard library in the program: 1",
  "npm packages in the user interface: 1",
  "",
  "tokio 1.0.0",
  "  Licence: MIT",
  "",
].join("\n");

/** Makes an .ipa with the Info.plist `plist` and runs check-ipa.sh on it. */
function checkIpa(plist, notices = NOTICES) {
  const folder = mkdtempSync(join(tmpdir(), "check-ipa-"));
  try {
    const app = join(folder, "stage", "Payload", "AI Chatrooms.app");
    mkdirSync(app, { recursive: true });
    writeFileSync(join(app, "Info.plist"), plist);
    mkdirSync(join(app, "assets"));
    if (notices !== null) writeFileSync(join(app, "assets", "THIRD-PARTY-NOTICES.txt"), notices);
    writeFileSync(join(app, "AI Chatrooms"), `\0${NOTICES}\0`);
    const build = join(folder, "build");
    mkdirSync(build);
    const zip = spawnSync("zip", ["-qr", join(build, "app.ipa"), "Payload"], {
      cwd: join(folder, "stage"),
      encoding: "utf8",
    });
    expect(zip.status, zip.stderr).toBe(0);
    return spawnSync("bash", [script, build, "", "0.2.0"], { encoding: "utf8" });
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
}

// check-ipa.sh reads the plist with PlistBuddy of macOS; the iOS jobs run on
// macOS.
describe.runIf(process.platform === "darwin")("check-ipa.sh on an .ipa", () => {
  test("passes with the camera text of Info.ios.plist", () => {
    const result = checkIpa(appPlist(cameraText));
    expect(result.status, result.stderr).toBe(0);
    expect(result.stdout).toContain("with the camera text");
    expect(result.stdout).toContain(
      "check-ipa: the licence notices are at Payload/AI Chatrooms.app/assets/THIRD-PARTY-NOTICES.txt and in the program",
    );
  });

  test("fails with the camera text but no notices file (#611)", () => {
    const result = checkIpa(appPlist(cameraText), null);
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("does not hold exactly one THIRD-PARTY-NOTICES.txt");
  });

  test.each([
    ["no camera text", undefined],
    ["an empty camera text", ""],
    ["another camera text", "The camera."],
  ])("fails with %s", (_name, camera) => {
    const result = checkIpa(appPlist(camera));
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("does not hold the camera text of Info.ios.plist");
  });
});
