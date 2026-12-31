// @vitest-environment node
// The scene manifest of the iPhone app (#646; docs/design-phone.md, section
// 24). With it, tao sends `Focused(true)` at "did become active", so the
// cover of the app lock goes after Control Center or the notification
// centre. check-ipa.sh fails without it, and launch-ios.sh proves the event
// after a trip to the background on the simulator.

import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";

const root = fileURLToPath(new URL("..", import.meta.url));
const script = join(root, "mobile", "scripts", "check-ipa.sh");
const iosPlist = readFileSync(join(root, "mobile", "src-tauri", "Info.ios.plist"), "utf8");
const launch = readFileSync(join(root, "mobile", "scripts", "launch-ios.sh"), "utf8");
const appRust = readFileSync(join(root, "mobile", "src-tauri", "src", "app.rs"), "utf8");

/** The camera text of Info.ios.plist, so that the check gets to the scene check. */
const cameraText = /<key>NSCameraUsageDescription<\/key>\s*<string>([^<]*)<\/string>/.exec(
  iosPlist,
)?.[1];

/** The scene manifest of an Info.plist, with `UIApplicationSupportsMultipleScenes` `multiple`. */
function sceneManifest(multiple) {
  return `  <key>UIApplicationSceneManifest</key>\n  <dict>\n    <key>UIApplicationSupportsMultipleScenes</key>\n    <${multiple}/>\n  </dict>\n`;
}

/** An Info.plist of the app with the camera text and the scene entries `scene`. */
function appPlist(scene) {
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
  <key>NSCameraUsageDescription</key>
  <string>${cameraText}</string>
${scene}</dict>
</plist>
`;
}

/** Makes an .ipa with the Info.plist `plist` and runs check-ipa.sh on it. */
function checkIpa(plist) {
  const folder = mkdtempSync(join(tmpdir(), "check-ipa-scene-"));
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

  test("check-ipa.sh checks the scene manifest after the camera text", () => {
    const text = readFileSync(script, "utf8");
    const check = text.indexOf(
      `scenes=$(/usr/libexec/PlistBuddy -c 'Print :UIApplicationSceneManifest:UIApplicationSupportsMultipleScenes' "$app/Info.plist" 2> /dev/null || true)`,
    );
    expect(check).toBeGreaterThan(text.indexOf("camera_text=$("));
    expect(text.slice(check)).toContain(`if [ "$scenes" != "false" ]; then`);
  });

  test("launch-ios.sh proves the return event after a trip, before the record", () => {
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
      // The line that the phone Rust writes for the window event.
      expect(appRust).toContain(`tracing::info!("phone: window event: ${event}");`);
    }
    expect(step).toContain('grep -qF -- "$room" "$out/ocr-back.txt"');
    // The process of the start comes back: no new start.
    expect(step).toContain('xcrun simctl launch "$device" "$bundle")');
    expect(step).not.toContain("--terminate-running-process");
  });

  test("app.rs gives each return event to the rule of the system", () => {
    /** The text of the match arm that starts with `head`, up to the next arm. */
    const arm = (head) => {
      const start = appRust.indexOf(head);
      expect(start, head).toBeGreaterThan(0);
      const rest = appRust.slice(start + head.length);
      return rest.slice(0, rest.search(/\n\s*(tauri::WindowEvent::|_ =>)/));
    };
    expect(arm("tauri::WindowEvent::Resumed => {")).toContain(
      "phone.back_from(mark, Back::Foreground).await;",
    );
    expect(arm("tauri::WindowEvent::Focused(true) => {")).toContain(
      "phone.back_from(mark, Back::Active).await;",
    );
    // Each return event takes its mark on the thread of the event.
    for (const head of [
      "tauri::WindowEvent::Resumed => {",
      "tauri::WindowEvent::Focused(true) => {",
    ]) {
      expect(arm(head)).toContain("let mark = phone.coming_back();");
    }
    const destroyed = appRust.slice(appRust.indexOf("tauri::WindowEvent::Destroyed"));
    expect(destroyed).toMatch(
      /^tauri::WindowEvent::Destroyed\s+if returns::stops_when_the_window_ends\(returns::THIS_SYSTEM\) =>\s+\{[^}]*std::process::exit\(0\);/,
    );
  });

  test("each start of launch-ios.sh turns off the notification question of the mock build", () => {
    const starts = launch
      .split("\n")
      .filter((line) => line.includes("xcrun simctl launch --terminate-running-process"));
    expect(starts.length).toBe(2);
    for (const line of starts) {
      expect(line).toContain("SIMCTL_CHILD_AICHATROOMS_NO_NOTICE_QUESTION=1 ");
    }
    // Only a debug build with the mock computer reads the variable.
    expect(appRust).toContain(
      '#[cfg(all(feature = "mock-computer", debug_assertions, mobile))]\nconst NO_NOTICE_QUESTION: &str = "AICHATROOMS_NO_NOTICE_QUESTION";',
    );
    expect(appRust).toContain(
      'if std::env::var_os(NO_NOTICE_QUESTION).is_some_and(|value| value == "1") {',
    );
  });
});

// check-ipa.sh reads the plist with PlistBuddy of macOS; the iOS jobs run on
// macOS. The pass case is in ios-camera.test.mjs: its app holds each file
// that the later checks need.
describe.runIf(process.platform === "darwin")("check-ipa.sh and the scene manifest", () => {
  test.each([
    ["no scene manifest", ""],
    ["several scenes", sceneManifest(true)],
    ["a manifest with no scene key", "  <key>UIApplicationSceneManifest</key>\n  <dict/>\n"],
  ])("fails with %s", (_name, scene) => {
    const result = checkIpa(appPlist(scene));
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("does not hold the scene manifest of Info.ios.plist");
  });

  test("passes the scene check with one scene", () => {
    const result = checkIpa(appPlist(sceneManifest(false)));
    expect(result.stdout).toContain("check-ipa: the app holds the scene manifest with one scene");
  });
});
