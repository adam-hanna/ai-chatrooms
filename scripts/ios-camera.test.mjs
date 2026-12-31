// @vitest-environment node
// The camera scan of the iPhone app in the scripts of mobile.yml and
// release.yml (#613; docs/design-phone.md, sections 8.1, 20.2 and 24):
// - mobile/scripts/check-ipa.sh and the camera text. iOS stops the app at the
//   camera scan when its Info.plist has no NSCameraUsageDescription, so the
//   check of the .ipa fails without it.
// - mobile/scripts/launch-ios.sh and the scan probe of the phone Rust.
// - The scene manifest of the iPhone app (#646): with it, the app gets an
//   event when it is active again after Control Center, so the cover of the
//   app lock goes. check-ipa.sh fails without it, and launch-ios.sh proves
//   the event after a trip to the background.

import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";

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
    expect(launch).toContain(`grep -qF "phone: scan probe: unavailable: ${noCode}" "$log"`);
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

describe("the scene manifest of the iPhone app", () => {
  test("Info.ios.plist has a scene manifest with one scene and no delegate class", () => {
    const manifest = /<key>UIApplicationSceneManifest<\/key>\s*<dict>([\s\S]*?)<\/dict>/.exec(
      iosPlist,
    )?.[1];
    expect(manifest).toBeDefined();
    expect(manifest).toMatch(/<key>UIApplicationSupportsMultipleScenes<\/key>\s*<false\/>/);
    // tao gives each scene its own delegate: a class name here would replace it.
    expect(manifest).not.toContain("UISceneConfigurations");
    expect(manifest).not.toContain("UISceneDelegateClassName");
  });

  test("check-ipa.sh checks the scene manifest of the app", () => {
    const text = readFileSync(script, "utf8");
    expect(text).toContain(
      `scenes=$(/usr/libexec/PlistBuddy -c 'Print :UIApplicationSceneManifest:UIApplicationSupportsMultipleScenes' "$app/Info.plist" 2> /dev/null || true)`,
    );
    expect(text).toContain(`if [ "$scenes" != "false" ]; then`);
  });

  test("launch-ios.sh proves the return event after a trip, before the record", () => {
    const launch = readFileSync(join(root, "mobile", "scripts", "launch-ios.sh"), "utf8");
    const proofs = launch.indexOf('echo "launch-ios: the app runs with the mock computer');
    const trip = launch.indexOf('xcrun simctl launch "$device" com.apple.Preferences');
    const record = launch.indexOf("record_question() {");
    expect(proofs).toBeGreaterThan(0);
    expect(trip).toBeGreaterThan(proofs);
    expect(record).toBeGreaterThan(trip);
    const step = launch.slice(trip, record);
    expect(step).toContain('[ "$resumed" -gt "$away" ] && [ "$active" -gt "$resumed" ]');
    for (const event of ["Suspended", "Resumed", "Focused(true)"]) {
      expect(step).toContain(`last_line "phone: window event: ${event}"`);
      // The lines that the phone Rust writes for each window event.
      expect(readFileSync(join(root, "mobile", "src-tauri", "src", "app.rs"), "utf8")).toContain(
        `tracing::info!("phone: window event: ${event}");`,
      );
    }
    expect(step).toContain('grep -qF -- "$room" "$out/ocr-back.txt"');
    // The process of the start comes back: no new start.
    expect(step).toContain('xcrun simctl launch "$device" "$bundle")');
    expect(step).not.toContain("--terminate-running-process");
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

/** The scene manifest of an Info.plist, with `UIApplicationSupportsMultipleScenes` `multiple`. */
function sceneManifest(multiple) {
  return `  <key>UIApplicationSceneManifest</key>\n  <dict>\n    <key>UIApplicationSupportsMultipleScenes</key>\n    <${multiple}/>\n  </dict>\n`;
}

/**
 * An Info.plist of the app, with the camera text `camera` (none when
 * undefined) and the scene entries `scene` (the manifest of Info.ios.plist
 * when undefined).
 */
function appPlist(camera, scene = sceneManifest(false)) {
  const entry =
    (camera === undefined
      ? ""
      : `  <key>NSCameraUsageDescription</key>\n  <string>${camera}</string>\n`) + scene;
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>dev.aichatrooms.phone</string>
  <key>CFBundleShortVersionString</key>
  <string>0.2.0</string>
  <key>CFBundleSupportedPlatforms</key>
  <array><string>iPhoneOS</string></array>
${entry}</dict>
</plist>
`;
}

/** Makes an .ipa with the Info.plist `plist` and runs check-ipa.sh on it. */
function checkIpa(plist) {
  const folder = mkdtempSync(join(tmpdir(), "check-ipa-"));
  try {
    const app = join(folder, "stage", "Payload", "AI Chatrooms.app");
    mkdirSync(app, { recursive: true });
    writeFileSync(join(app, "Info.plist"), plist);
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
    expect(result.stdout).toContain("with the camera text and the scene manifest");
  });

  test.each([
    ["no scene manifest", ""],
    ["several scenes", sceneManifest(true)],
    ["a manifest with no scene key", "  <key>UIApplicationSceneManifest</key>\n  <dict/>\n"],
  ])("fails with %s", (_name, scene) => {
    const result = checkIpa(appPlist(cameraText, scene));
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("does not hold the scene manifest of Info.ios.plist");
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
