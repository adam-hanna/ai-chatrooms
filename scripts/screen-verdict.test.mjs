// The verdicts of the Android screen checks (mobile/scripts/screen-verdict.mjs)
// on recorded values: each check must fail on the faults that the runs of
// PR #635 showed (review of PR #635, verify round 3, P2-2).

import { describe, expect, test } from "vitest";
import {
  barsVerdict,
  barWindows,
  crashVerdict,
  keyboardVerdict,
  refocusVerdict,
  webViewBounds,
} from "../mobile/scripts/screen-verdict.mjs";

// `dumpsys window windows` of run 52901178688, API 35, turned (rotation 1),
// cut to the lines that the check reads.
const TURNED = `WINDOW MANAGER WINDOWS (dumpsys window windows)
  Window #0 Window{ad736e3 u0 ScreenDecorOverlayBottom}:
    mAttrs={(0,0)(20xfill) gr=RIGHT CENTER_VERTICAL ty=NAVIGATION_BAR_PANEL fmt=TRANSLUCENT
    Frames: parent=[0,0][640,320] display=[0,0][640,320] frame=[620,0][640,320] last=[620,0][640,320] insetsChanged=false
    isVisible=false
  Window #2 Window{169ce24 u0 Taskbar}:
    mAttrs={(0,0)(fillx24) gr=BOTTOM CENTER_VERTICAL sim={adjust=nothing} layoutInDisplayCutoutMode=always ty=NAVIGATION_BAR fmt=TRANSLUCENT
    Frames: parent=[0,0][640,320] display=[0,0][640,320] frame=[0,296][640,320] last=[0,296][640,320] insetsChanged=false
    isVisible=true
  Window #4 Window{981a8cb u0 StatusBar}:
    mAttrs={(0,0)(fillx24) gr=TOP CENTER_VERTICAL sim={adjust=pan} layoutInDisplayCutoutMode=always ty=STATUS_BAR fmt=TRANSLUCENT
    Frames: parent=[0,0][640,320] display=[0,0][640,320] frame=[0,0][640,24] last=[0,0][640,24] insetsChanged=false
    isVisible=true
  Window #7 Window{a2e2924 u0 dev.aichatrooms.phone/dev.aichatrooms.phone.MainActivity}:
    mAttrs={(0,0)(fillxfill) sim={adjust=resize} layoutInDisplayCutoutMode=always ty=BASE_APPLICATION wanim=0x1030309
    Frames: parent=[0,0][640,320] display=[0,0][640,320] frame=[0,0][640,320] last=[0,0][640,320] insetsChanged=false
    isVisible=true
`;

// The same with the 3-button bar on the right side (48 px).
const THREE_BUTTON = TURNED.replace(
  "frame=[0,296][640,320] last=[0,296][640,320]",
  "frame=[592,0][640,320] last=[592,0][640,320]",
);

const tree = (bounds) =>
  `<hierarchy rotation="1"><node index="0" text="" class="android.widget.FrameLayout" package="dev.aichatrooms.phone" bounds="[0,0][640,320]"><node index="0" text="" class="android.webkit.WebView" package="dev.aichatrooms.phone" content-desc="" bounds="${bounds}" /></node></hierarchy>`;

describe("the system bars", () => {
  test("only the visible status bar and navigation bar count", () => {
    expect(barWindows(TURNED)).toEqual([
      { type: "NAVIGATION_BAR", box: [0, 296, 640, 320] },
      { type: "STATUS_BAR", box: [0, 0, 640, 24] },
    ]);
    expect(webViewBounds(tree("[0,24][640,296]"))).toEqual([0, 24, 640, 296]);
  });

  test("the padding of run 52901178688 passes", () => {
    const lines = barsVerdict(TURNED, tree("[0,24][640,296]"), "rotation-1");
    expect(lines).toHaveLength(2);
    expect(lines.every((line) => line.startsWith("PASS"))).toBe(true);
  });

  // Run 52898322735: after the 3-button overlay the new activity had no
  // listener, and the page filled the window (innerWidth 640, innerHeight
  // 320 at a ratio of 1, page-threebutton-rotation-1.json of API 34).
  test("a WebView with no padding fails under each bar", () => {
    const lines = barsVerdict(THREE_BUTTON, tree("[0,0][640,320]"), "threebutton-rotation-1");
    expect(lines.filter((line) => line.startsWith("FAIL"))).toHaveLength(2);
  });

  // Run 52896451778: the padding of the screen upright stayed after the turn
  // (innerWidth 640, innerHeight 248: top 24, bottom 48, right 0).
  test("an old padding fails under the 3-button bar on its side", () => {
    const lines = barsVerdict(THREE_BUTTON, tree("[0,24][640,272]"), "threebutton-rotation-1");
    expect(lines).toContain(
      "FAIL bars threebutton-rotation-1: the WebView [0,24,640,272] is under the navigation bar [592,0,640,320]",
    );
    expect(
      barsVerdict(THREE_BUTTON, tree("[0,24][592,320]"), "x").every((line) =>
        line.startsWith("PASS"),
      ),
    ).toBe(true);
  });

  // Verify round 4, P3-2: a new format of the dump must not turn each bar
  // check into a value. The API 34 image has no navigation bar, so only the
  // status bar is required.
  test("no status bar is a failure, no navigation bar is not", () => {
    const noStatusBar = [
      "FAIL bars x: the window dump has no visible status bar (a new format of `dumpsys window windows`?)",
    ];
    expect(barsVerdict("", tree("[0,0][320,640]"), "x")).toEqual(noStatusBar);
    expect(barsVerdict(TURNED.replaceAll("ty=", "type="), tree("[0,24][640,296]"), "x")).toEqual(
      noStatusBar,
    );
    const noNavigationBar = TURNED.replace("ty=NAVIGATION_BAR fmt", "ty=NAVIGATION_BAR_GONE fmt");
    expect(barsVerdict(noNavigationBar, tree("[0,24][640,320]"), "x")).toEqual([
      "PASS bars x: the WebView [0,24,640,320] is clear of the status bar [0,0,640,24]",
    ]);
    expect(barsVerdict(TURNED, "<hierarchy />", "x")).toEqual([
      "FAIL bars x: no WebView in the screen tree",
    ]);
  });

  test("a status bar that Android hides does not count", () => {
    const hidden = TURNED.replace(/(ty=STATUS_BAR[\s\S]*?)isVisible=true/, "$1isVisible=false");
    expect(barWindows(hidden).map((bar) => bar.type)).toEqual(["NAVIGATION_BAR"]);
    expect(barsVerdict(hidden, tree("[0,24][640,296]"), "x")[0]).toMatch(/^FAIL/);
  });
});

// The lines of the whole log of run 52965005346 (API 34) that the crash check
// reads: the three starts of the app process by the scripts (the first start,
// the cold start in the dark mode, the start under the cutout) with their
// force-stops, and the crash of uiautomator (another process) of that run.
const RUN5_LOG = `--------- beginning of main
12-31 12:36:47.667   508   536 I ActivityManager: Start proc 2021:dev.aichatrooms.phone/u0a141 for next-top-activity {dev.aichatrooms.phone/dev.aichatrooms.phone.MainActivity}
12-31 12:38:37.288   508  1153 I ActivityManager: Force stopping dev.aichatrooms.phone appid=10141 user=0: from pid 2993
12-31 12:38:37.292   508  1153 I ActivityManager: Killing 2021:dev.aichatrooms.phone/u0a141 (adj 0): stop dev.aichatrooms.phone due to from pid 2993
12-31 12:38:37.457   508   536 I ActivityManager: Start proc 3008:dev.aichatrooms.phone/u0a141 for next-top-activity {dev.aichatrooms.phone/dev.aichatrooms.phone.MainActivity}
12-31 12:38:56.677   508  2502 I ActivityManager: Force stopping dev.aichatrooms.phone appid=10141 user=0: from pid 3188
12-31 12:38:56.678   508  2502 I ActivityManager: Killing 3008:dev.aichatrooms.phone/u0a141 (adj 0): stop dev.aichatrooms.phone due to from pid 3188
12-31 12:38:56.824   508   536 I ActivityManager: Start proc 3199:dev.aichatrooms.phone/u0a141 for next-top-activity {dev.aichatrooms.phone/dev.aichatrooms.phone.MainActivity}
--------- beginning of crash
12-31 12:38:58.679  3198  3229 E AndroidRuntime: FATAL EXCEPTION: UiAutomation
12-31 12:38:58.679  3198  3229 E AndroidRuntime: PID: 3198
12-31 12:38:58.679  3198  3229 E AndroidRuntime: java.lang.RuntimeException: Bad file descriptor
`;
const RUN5_CRASH = RUN5_LOG.slice(RUN5_LOG.indexOf("--------- beginning of crash"));
const PACKAGE = "dev.aichatrooms.phone";

// A stop of the app in the middle of the checks (here a force-stop between
// the turns and the keyboard), after which a step opens the app again.
const STOPPED_IN_THE_MIDDLE = RUN5_LOG.replace(
  "12-31 12:38:37.288",
  `12-31 12:37:30.100   508  1153 I ActivityManager: Force stopping dev.aichatrooms.phone appid=10141 user=0: from pid 2800
12-31 12:37:30.105   508  1153 I ActivityManager: Killing 2021:dev.aichatrooms.phone/u0a141 (adj 0): stop dev.aichatrooms.phone due to from pid 2800
12-31 12:37:31.400   508   536 I ActivityManager: Start proc 2830:dev.aichatrooms.phone/u0a141 for next-top-activity {dev.aichatrooms.phone/dev.aichatrooms.phone.MainActivity}
12-31 12:38:37.288`,
);

// A Java crash of the app process in the crash buffer.
const APP_CRASH = `--------- beginning of crash
12-31 12:37:30.100  2021  2021 E AndroidRuntime: FATAL EXCEPTION: main
12-31 12:37:30.100  2021  2021 E AndroidRuntime: Process: dev.aichatrooms.phone, PID: 2021
12-31 12:37:30.100  2021  2021 E AndroidRuntime: java.lang.IllegalStateException: invented
`;

// Verify round 4, P2-A: a crash or a stop of the app during the checks fails
// the job, also when a later step opened the room again.
describe("the app does not stop by itself", () => {
  test("the log of run 52965005346 passes, also with the crash of uiautomator", () => {
    const lines = crashVerdict(RUN5_LOG, RUN5_CRASH, PACKAGE, 3);
    expect(lines).toEqual([
      "PASS the app process started 3 times, and the scripts started it 3 times",
      "PASS the log has no crash of the app",
      "PASS the log has no ANR of the app",
    ]);
  });

  test("a stop in the middle and a new start fail", () => {
    expect(crashVerdict(STOPPED_IN_THE_MIDDLE, RUN5_CRASH, PACKAGE, 3)[0]).toBe(
      "FAIL the app process started 4 times, and the scripts started it 3 times",
    );
  });

  test("fewer starts than the scripts made fail (the log lost lines or has a new format)", () => {
    expect(crashVerdict(RUN5_LOG, RUN5_CRASH, PACKAGE, 4)[0]).toMatch(/^FAIL/);
    expect(crashVerdict("", "", PACKAGE, 1)[0]).toMatch(/^FAIL/);
  });

  test("a crash of the app fails, in the crash buffer or in the whole log", () => {
    expect(crashVerdict(RUN5_LOG, APP_CRASH, PACKAGE, 3)[1]).toBe(
      "FAIL the log has a crash of the app: 12-31 12:37:30.100  2021  2021 E AndroidRuntime: Process: dev.aichatrooms.phone, PID: 2021",
    );
    expect(crashVerdict(RUN5_LOG + APP_CRASH, "", PACKAGE, 3)[1]).toMatch(/^FAIL/);
    const native =
      "12-31 12:37:30.100  2900  2900 F DEBUG   : pid: 2021, tid: 2040, name: tokio-runtime  >>> dev.aichatrooms.phone <<<\n";
    expect(crashVerdict(RUN5_LOG, native, PACKAGE, 3)[1]).toMatch(/^FAIL/);
  });

  test("an ANR of the app fails", () => {
    const anr = `${RUN5_LOG}12-31 12:37:30.100   508   530 E ActivityManager: ANR in dev.aichatrooms.phone (dev.aichatrooms.phone/.MainActivity)\n`;
    expect(crashVerdict(anr, RUN5_CRASH, PACKAGE, 3)[2]).toMatch(/^FAIL/);
  });
});

// Page values of the headless Chrome check of the PR (screen-values.js at
// 320 x 640, then a keyboard that leaves 357 px, as on the emulator).
const UPRIGHT = {
  innerHeight: 640,
  composerTop: 482.875,
  composerBottom: 540.875,
  composerCovered: null,
  sendTop: 588,
  sendBottom: 632,
  focused: false,
  factsShown: true,
  approvalSignal: true,
};
const FIXED = {
  innerHeight: 357,
  composerTop: 200.875,
  composerBottom: 258.875,
  composerCovered: null,
  sendTop: 306,
  sendBottom: 350,
  focused: true,
  factsShown: false,
  approvalSignal: true,
};

describe("the keyboard", () => {
  test("the fixed layout passes each check", () => {
    const lines = keyboardVerdict(UPRIGHT, FIXED, "upright");
    expect(lines).toHaveLength(5);
    expect(lines.every((line) => line.startsWith("PASS"))).toBe(true);
  });

  // The CSS of run 52898322735: the line of the room broke the name into one
  // letter on each line and covered the text field. The old check passed.
  test("a covered text field fails", () => {
    const lines = keyboardVerdict(
      UPRIGHT,
      {
        ...FIXED,
        composerTop: 199.5,
        composerBottom: 257.5,
        composerCovered: "DIV.room-phone-top",
        sendTop: 304.625,
        sendBottom: 348.625,
        factsShown: true,
      },
      "upright",
    );
    expect(lines).toEqual([
      "PASS keyboard upright: the viewport got lower for the keyboard (640 -> 357 CSS px)",
      "PASS keyboard upright: the text field is in the viewport (199.5..257.5 of 357)",
      "FAIL keyboard upright: the text field is under DIV.room-phone-top",
      "PASS keyboard upright: Send is in the viewport (304.625..348.625 of 357)",
      "PASS keyboard upright: the count of the requests still shows",
    ]);
  });

  // The CSS of 2c7dafa4 (verify round 3): Send 91 px under the viewport, and
  // the count of the requests gone while the keyboard is open.
  test("Send under the viewport and a lost count fail", () => {
    const lines = keyboardVerdict(
      UPRIGHT,
      {
        ...FIXED,
        composerTop: 298.875,
        composerBottom: 356.875,
        sendTop: 404,
        sendBottom: 448,
        factsShown: true,
        approvalSignal: false,
      },
      "upright",
    );
    expect(lines.filter((line) => line.startsWith("FAIL"))).toEqual([
      "FAIL keyboard upright: Send is in the viewport (404..448 of 357)",
      "FAIL keyboard upright: the count of the requests still shows",
    ]);
  });

  test("a viewport that does not get lower fails (run 52896451778)", () => {
    const lines = keyboardVerdict(
      { ...UPRIGHT, innerHeight: 616 },
      { ...FIXED, innerHeight: 616, composerTop: 458.875, composerBottom: 516.875 },
      "upright",
    );
    expect(lines[0]).toBe(
      "FAIL keyboard upright: the viewport got lower for the keyboard (616 -> 616 CSS px)",
    );
  });

  test("no page value is a failure", () => {
    expect(keyboardVerdict(null, FIXED, "x")).toEqual(["FAIL keyboard x: no value of the page"]);
  });

  test("the rows come back when the focus leaves the field", () => {
    const back = { ...FIXED, focused: false, factsShown: true };
    expect(refocusVerdict(UPRIGHT, back, "x")[0]).toMatch(/^PASS/);
    expect(refocusVerdict(UPRIGHT, { ...back, factsShown: false }, "x")[0]).toMatch(/^FAIL/);
    expect(refocusVerdict(UPRIGHT, { ...back, focused: true }, "x")[0]).toMatch(/^FAIL/);
  });
});
