// The verdicts of android-screen-checks.sh, as plain functions, so that a
// test (scripts/screen-verdict.test.mjs) runs each check on recorded values
// of the Android runs of PR #635, also on the faults that a person found in
// the screenshots of run 52898322735.
//
//   node screen-verdict.mjs keyboard <before.json> <after.json> <name>
//   node screen-verdict.mjs refocus <before.json> <after.json> <name>
//   node screen-verdict.mjs bars <dumpsys window windows> <screen tree> <name>
//   node screen-verdict.mjs crash <whole log> <crash log> <package> <starts>
//
// Each prints one line for each check: "PASS <text>", "FAIL <text>" or
// "INFO <text>". The shell script writes the lines to checks.txt.

import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

/** The checks of the keyboard step, from the page values before and with the keyboard. */
export function keyboardVerdict(before, after, name) {
  const lines = [];
  const pass = (ok, text) => lines.push(`${ok ? "PASS" : "FAIL"} keyboard ${name}: ${text}`);
  if (before === null || after === null || after.composerBottom === null) {
    lines.push(`FAIL keyboard ${name}: no value of the page`);
    return lines;
  }
  const height = after.innerHeight;
  pass(
    height <= before.innerHeight - 100,
    `the viewport got lower for the keyboard (${before.innerHeight} -> ${height} CSS px)`,
  );
  // 2 px for the border: the WebView scrolls the field just into view.
  pass(
    after.composerBottom <= height + 2 && after.composerTop >= 0,
    `the text field is in the viewport (${after.composerTop}..${after.composerBottom} of ${height})`,
  );
  pass(
    after.composerCovered === null,
    after.composerCovered === null
      ? "nothing covers the text field"
      : `the text field is under ${after.composerCovered}`,
  );
  pass(
    after.sendBottom !== null && after.sendTop >= 0 && after.sendBottom <= height + 2,
    `Send is in the viewport (${after.sendTop}..${after.sendBottom} of ${height})`,
  );
  if (before.approvalSignal === true) {
    pass(after.approvalSignal === true, "the count of the requests still shows");
  }
  return lines;
}

/** The rows that the focus hid come back when the text field loses the focus. */
export function refocusVerdict(before, after, name) {
  if (before === null || after === null) return [`FAIL refocus ${name}: no value of the page`];
  const ok = after.focused === false && after.factsShown === before.factsShown;
  return [
    `${ok ? "PASS" : "FAIL"} refocus ${name}: the rows of the room are back after the focus left the field (facts shown: ${after.factsShown})`,
  ];
}

/** `[x1, y1, x2, y2]` from "[x1,y1][x2,y2]". */
function frame(text) {
  const n = text.match(/\d+/g).map(Number);
  return [n[0], n[1], n[2], n[3]];
}

/** The visible status bar and navigation bar windows of `dumpsys window windows`. */
export function barWindows(dumpsys) {
  const bars = [];
  for (const block of dumpsys.split(/\n {2}Window #/).slice(1)) {
    const type = block.match(/ ty=([A-Z_]+)/)?.[1];
    if (type !== "STATUS_BAR" && type !== "NAVIGATION_BAR") continue;
    if (!/isVisible=true/.test(block)) continue;
    const found = block.match(/Frames:[^\n]* frame=(\[\d+,\d+\]\[\d+,\d+\])/)?.[1];
    if (found === undefined) continue;
    const box = frame(found);
    if (box[2] > box[0] && box[3] > box[1]) bars.push({ type, box });
  }
  return bars;
}

/** The bounds of the WebView in a screen tree of `uiautomator dump`. */
export function webViewBounds(tree) {
  const found = tree.match(
    /class="android\.webkit\.WebView"[^>]*bounds="(\[\d+,\d+\]\[\d+,\d+\])"/,
  )?.[1];
  return found === undefined ? null : frame(found);
}

function overlap(a, b) {
  return a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
}

/** The WebView is under no system bar. */
export function barsVerdict(dumpsys, tree, name) {
  const view = webViewBounds(tree);
  if (view === null) return [`FAIL bars ${name}: no WebView in the screen tree`];
  const bars = barWindows(dumpsys);
  // Each step of the script shows the status bar (also on its side, in both
  // images). No status bar is a fault, or a new format of the dump that the
  // check no longer reads. A navigation bar is not required: the API 34
  // image shows none.
  if (!bars.some((bar) => bar.type === "STATUS_BAR")) {
    return [
      `FAIL bars ${name}: the window dump has no visible status bar (a new format of \`dumpsys window windows\`?)`,
    ];
  }
  const lines = [];
  for (const bar of bars) {
    const ok = !overlap(view, bar.box);
    lines.push(
      `${ok ? "PASS" : "FAIL"} bars ${name}: the WebView [${view}] ${ok ? "is clear of" : "is under"} the ${bar.type === "STATUS_BAR" ? "status bar" : "navigation bar"} [${bar.box}]`,
    );
  }
  return lines;
}

function escape(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * The app did not stop by itself during the checks. `log` is the whole log
 * (`adb logcat -d`, with the crash buffer), `crash` the crash buffer
 * (`adb logcat -d -b crash`), `starts` the count of the starts of the app
 * process that the scripts make (the first start, and each start after a
 * force-stop). A crash, an ANR or a start that the scripts did not make (the
 * process died, and a step opened the app again) is a FAIL.
 */
export function crashVerdict(log, crash, pkg, starts) {
  const name = escape(pkg);
  const lines = [];
  const started = log.match(new RegExp(`Start proc \\d+:${name}/`, "g"))?.length ?? 0;
  lines.push(
    `${started === starts ? "PASS" : "FAIL"} the app process started ${started} times, and the scripts started it ${starts} times`,
  );
  // A Java crash names the process ("Process: <package>, PID: n"), a native
  // crash names it between ">>>" and "<<<". The crash of another process (for
  // example of uiautomator) has neither.
  const crashed = new RegExp(`Process: ${name}[,\\s]|>>> ${name}(:\\S+)? <<<`);
  const found = `${crash}\n${log}`.split("\n").find((line) => crashed.test(line));
  lines.push(
    found === undefined
      ? "PASS the log has no crash of the app"
      : `FAIL the log has a crash of the app: ${found.trim()}`,
  );
  const anr = log.split("\n").find((line) => new RegExp(`ANR in ${name}(\\s|:|$)`).test(line));
  lines.push(
    anr === undefined
      ? "PASS the log has no ANR of the app"
      : `FAIL the log has an ANR of the app: ${anr.trim()}`,
  );
  return lines;
}

function json(path) {
  try {
    return JSON.parse(readFileSync(path, "utf8"));
  } catch {
    return null;
  }
}

function text(path) {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return "";
  }
}

if (process.argv[1] !== undefined && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [kind, first, second, name, count] = process.argv.slice(2);
  const lines =
    kind === "keyboard"
      ? keyboardVerdict(json(first), json(second), name)
      : kind === "refocus"
        ? refocusVerdict(json(first), json(second), name)
        : kind === "bars"
          ? barsVerdict(text(first), text(second), name)
          : kind === "crash"
            ? crashVerdict(text(first), text(second), name, Number(count))
            : [`FAIL screen-verdict: no check "${kind}"`];
  for (const line of lines) console.log(line);
}
