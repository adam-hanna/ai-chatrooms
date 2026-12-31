#!/usr/bin/env bash
# The checks of the screen of the phone app on an Android emulator, after
# launch-android.sh showed a room (docs/design-phone.md, sections 14.1 and
# 24; the Android run of PR #635). The app is a debug build with the mock
# computer, so each text is the invented data of the recorded answers.
#
#   android-screen-checks.sh <out folder> <package> <room name> <message text>
#
# Each step writes a screenshot and, where it can, a value of the page (over
# the debugging port of the WebView, mobile/scripts/page-eval.mjs) or of
# Android (dumpsys). Each check writes one line "PASS", "FAIL" or "INFO" to
# <out>/checks.txt. The script runs each step also after a failed one, and
# exits 1 at the end when a check failed.
#
# The checks (the verdicts are in screen-verdict.mjs, with a test on
# recorded values):
# - the page leaves the insets to the native side (data-insets="native", a
#   body padding of 0);
# - at each step the WebView is under no visible status bar or navigation
#   bar (the frames of `dumpsys window windows` against the bounds of the
#   WebView in the screen tree): at the start, after Home, in both turns,
#   with the 3-button bar upright and on its side, in the dark mode (also a
#   cold start) and under the cutout;
# - upright with the keyboard: the viewport got lower, the text field is in
#   it and nothing covers it, Send is in it, the count of the requests still
#   shows; after the focus leaves the field, the rows of the room are back;
# - the room shows again after Home, and the list of rooms after a new start;
# - the log has the padding line of mobile/plugins/insets, also with the
#   keyboard, and no failure line;
# - the app did not stop by itself: the room is still on the screen before
#   the turns and before the keyboard, the log has no crash and no ANR of the
#   app, and the app process started only as often as the scripts started it.
# The keyboard on its side gives values only.
#
# Android stopped the app on an emulator with Google Play services (run
# 52899874145). The job uses the image with no Google Play services, so a
# room that is not on the screen is a fault of the app: a FAIL.
set -uo pipefail

out=${1:?usage: android-screen-checks.sh <out> <package> <room> <message>}
package=${2:?usage: android-screen-checks.sh <out> <package> <room> <message>}
room=${3:?usage: android-screen-checks.sh <out> <package> <room> <message>}
message=${4:?usage: android-screen-checks.sh <out> <package> <room> <message>}
here=$(cd "$(dirname "$0")" && pwd)
checks="$out/checks.txt"
port=9333
failed=0
# The starts of the app process by the scripts: launch-android.sh started it
# one time. Each force-stop and start below adds one.
starts=1
: > "$checks"

note() {
  echo "$1 $2" | tee -a "$checks"
  if [ "$1" = FAIL ]; then failed=1; fi
}

shot() {
  sleep "${2:-3}"
  adb exec-out screencap -p > "$out/android-$1.png" || note INFO "no screenshot $1"
}

# The screen tree into "$out/$1.xml".
dump() {
  adb shell uiautomator dump /sdcard/window.xml > /dev/null 2>&1 &&
    adb pull /sdcard/window.xml "$out/$1.xml" > /dev/null 2>&1
}

# Waits until the screen tree has the text $2, at most $3 seconds.
wait_for_text() {
  local name=$1 text=$2 limit=$3 waited=0
  while [ "$waited" -lt "$limit" ]; do
    if dump "$name" && grep -qF -- "$text" "$out/$name.xml"; then
      return 0
    fi
    sleep 3
    waited=$((waited + 3))
  done
  return 1
}

# Forwards the debugging port of the WebView of the app process now (another
# app on the image can have a WebView with a port too).
forward() {
  local pid socket
  pid=$(adb shell pidof "$package" | tr -d '\r' | awk '{print $1}')
  if [ -z "$pid" ]; then
    return 1
  fi
  socket=$(adb shell cat /proc/net/unix | grep -oE "webview_devtools_remote_$pid\b" | head -n 1)
  if [ -z "$socket" ]; then
    return 1
  fi
  adb forward "tcp:$port" "localabstract:$socket" > /dev/null
}

# One value of the page as JSON, or the empty text.
page() {
  forward && node "$here/page-eval.mjs" "$port" "$1" 2> "$out/page-eval-error.txt"
}

# The values of the page that the checks read, as one JSON object.
values_js=$(cat "$here/screen-values.js")

# Writes the values of the page to "$out/page-$1.json" and prints them.
values() {
  local json
  json=$(page "$values_js") || json=""
  echo "${json:-null}" > "$out/page-$1.json"
  echo "page $1: ${json:-no value}"
}

# The bounds "x1 y1 x2 y2" of the first node of class $2 in "$out/$1.xml".
bounds_of() {
  grep -oE "class=\"$2\"[^>]*bounds=\"\[[0-9]+,[0-9]+\]\[[0-9]+,[0-9]+\]\"" "$out/$1.xml" |
    head -n 1 | grep -oE '\[[0-9]+,[0-9]+\]\[[0-9]+,[0-9]+\]' | tr -c '0-9' ' '
}

# Brings the app to the front and opens the room: after a new start the app
# shows the list of rooms. The screen tree goes into "$out/$1.xml".
open_room() {
  local name=$1 bounds x1 y1 x2 y2
  adb shell am start -n "$package/.MainActivity" > /dev/null
  if wait_for_text "$name" "$message" 20; then
    return 0
  fi
  wait_for_text "$name" "$room" 120 || return 1
  bounds=$(grep -oE "(text|content-desc)=\"$room[^\"]*\"[^>]*bounds=\"\[[0-9]+,[0-9]+\]\[[0-9]+,[0-9]+\]\"" "$out/$name.xml" |
    head -n 1 | grep -oE '\[[0-9]+,[0-9]+\]\[[0-9]+,[0-9]+\]' | tr -c '0-9' ' ')
  [ -n "$bounds" ] || return 1
  read -r x1 y1 x2 y2 <<< "$bounds"
  adb shell input tap $(((x1 + x2) / 2)) $(((y1 + y2) / 2))
  wait_for_text "$name" "$message" 60 && sleep 3
}

# Writes the lines of one verdict of screen-verdict.mjs to checks.txt. With
# the mark INFO a failure is only a value.
verdict() {
  local mark=$1 line
  shift
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    if [ "$mark" = INFO ] && [ "${line%% *}" = FAIL ]; then
      line="INFO ${line#FAIL }"
    fi
    note "${line%% *}" "${line#* }"
  done < <(node "$here/screen-verdict.mjs" "$@")
}

# The WebView is under no system bar now. $1 names the step.
bars() {
  adb shell dumpsys window windows > "$out/dumpsys-window-$1.txt" 2>&1 || true
  if dump "bars-$1"; then
    verdict PASS bars "$out/dumpsys-window-$1.txt" "$out/bars-$1.xml" "$1"
  else
    note FAIL "bars $1: no screen tree"
  fi
}

# The room is still on the screen (upright). Else the app stopped or lost
# its page: a FAIL. The room then opens again, so that the later steps still
# give their values. $1 names the step.
ensure_room() {
  if dump "$1-check" && grep -qF -- "$message" "$out/$1-check.xml"; then
    note PASS "$1: the room is still on the screen"
    return 0
  fi
  note FAIL "$1: the room was not on the screen (the app stopped or lost its page; see the crash checks at the end); it opens again"
  open_room "$1-again" || note FAIL "$1: the room did not open again"
}

# The app process stops, and the app starts again (a cold start).
cold_start() {
  adb shell am force-stop "$package"
  starts=$((starts + 1))
  adb shell am start -n "$package/.MainActivity" > /dev/null
}

# The keyboard: tap the text field of the composer, type, take a screenshot
# and read the page; then the field loses the focus, and the rows of the room
# must come back. $1 names the step; $2 is PASS for a check, INFO for values
# only.
keyboard() {
  local name=$1 mark=$2 bounds=""
  if dump "keyboard-$name-before"; then
    bounds=$(bounds_of "keyboard-$name-before" android.widget.EditText)
  fi
  if [ -z "$bounds" ]; then
    note "$([ "$mark" = PASS ] && echo FAIL || echo INFO)" "keyboard $name: no text field of the composer in the screen tree"
    return
  fi
  values "before-keyboard-$name" > /dev/null
  read -r fx1 fy1 fx2 fy2 <<< "$bounds"
  adb shell input tap $(((fx1 + fx2) / 2)) $(((fy1 + fy2) / 2))
  sleep 2
  adb shell input text hello
  sleep 3
  adb shell dumpsys input_method > "$out/dumpsys-input-method-$name.txt" 2>&1 || true
  shot "keyboard-$name" 1
  values "keyboard-$name"
  if grep -q 'mInputShown=true' "$out/dumpsys-input-method-$name.txt"; then
    verdict "$mark" keyboard "$out/page-before-keyboard-$name.json" "$out/page-keyboard-$name.json" "$name"
  else
    note "$([ "$mark" = PASS ] && echo FAIL || echo INFO)" "keyboard $name: the keyboard did not show; see android-keyboard-$name.png"
  fi
  page 'document.activeElement instanceof HTMLElement && document.activeElement.blur(), true' > /dev/null || true
  sleep 2
  if adb shell dumpsys input_method | grep -q 'mInputShown=true'; then
    adb shell input keyevent KEYCODE_BACK
    sleep 2
  fi
  values "refocus-$name" > /dev/null
  verdict "$mark" refocus "$out/page-before-keyboard-$name.json" "$out/page-refocus-$name.json" "$name"
}

# 1. The start: the window and its insets, and the values of the page.
values start
if [ -s "$out/page-start.json" ] && [ "$(cat "$out/page-start.json")" != null ]; then
  if grep -q '"insets":"native"' "$out/page-start.json"; then
    note PASS "the page has data-insets=native"
  else
    note FAIL "the page has no data-insets=native: $(cat "$out/page-start.json")"
  fi
  if grep -q '"padding":"0px 0px 0px 0px"' "$out/page-start.json"; then
    note PASS "the body has no padding of its own (no second space)"
  else
    note FAIL "the body has a padding: $(cat "$out/page-start.json")"
  fi
else
  note FAIL "no value of the page (no debugging port): $(cat "$out/page-eval-error.txt" 2> /dev/null)"
fi
bars start

# 2. Home, then the app again: the room shows again.
adb shell input keyevent KEYCODE_HOME
sleep 3
adb shell am start -n "$package/.MainActivity" > /dev/null
if wait_for_text resumed "$message" 60; then
  note PASS "the room shows again after Home"
else
  note FAIL "the room did not show again after Home"
fi
shot resumed
values resumed
bars resumed

# 3. A turn of the phone both ways.
ensure_room rotation
adb shell settings put system accelerometer_rotation 0
for turn in 1 3; do
  adb shell settings put system user_rotation "$turn"
  shot "rotation-$turn" 4
  values "rotation-$turn"
  bars "rotation-$turn"
done
adb shell settings put system user_rotation 0
sleep 3

# 4. The keyboard, upright and turned.
ensure_room keyboard
keyboard upright PASS
adb shell settings put system user_rotation 1
sleep 4
keyboard rotation-1 INFO
adb shell settings put system user_rotation 0
sleep 3

# 5. The 3-button navigation bar, upright and on its side. Android makes the
# activity again, so the app shows the list of rooms (issue #645).
adb shell cmd overlay list > "$out/overlays.txt" 2>&1 || true
three=com.android.internal.systemui.navbar.threebutton
if grep -qF "$three" "$out/overlays.txt"; then
  adb shell cmd overlay enable-exclusive --category "$three" > /dev/null 2>&1 ||
    adb shell cmd overlay enable "$three" > /dev/null 2>&1 || true
  wait_for_text threebutton-list "$room" 60 || true
  shot threebutton
  bars threebutton
  adb shell settings put system user_rotation 1
  shot threebutton-rotation-1 4
  values threebutton-rotation-1
  bars threebutton-rotation-1
  adb shell settings put system user_rotation 0
  sleep 3
else
  note INFO "no 3-button overlay on this image"
fi

# 6. The dark mode: a change while the app runs, then a cold start.
adb shell cmd uimode night yes > /dev/null 2>&1 || true
shot dark 4
bars dark
cold_start
if wait_for_text dark-cold "$room" 120; then
  note PASS "the list of rooms shows at a cold start in the dark mode"
else
  note FAIL "the list of rooms did not show at a cold start in the dark mode"
fi
shot dark-cold
bars dark-cold
adb shell cmd uimode night no > /dev/null 2>&1 || true
sleep 3

# 7. The display cutout: a new start under the "tall" cutout.
tall=com.android.internal.display.cutout.emulation.tall
if grep -qF "$tall" "$out/overlays.txt"; then
  adb shell cmd overlay enable "$tall" > /dev/null 2>&1 || true
  sleep 3
  cold_start
  if wait_for_text cutout "$room" 120; then
    note PASS "the list of rooms shows with the cutout"
  else
    note FAIL "the list of rooms did not show with the cutout"
  fi
  shot cutout
  values cutout
  bars cutout
  adb shell cmd overlay disable "$tall" > /dev/null 2>&1 || true
else
  note INFO "no cutout overlay on this image"
fi

# 8. The whole log (all processes: the app started more than once), the
# crashes, and the lines of mobile/plugins/insets.
adb logcat -d > "$out/logcat-all.txt" 2>&1 || true
adb logcat -d -b crash > "$out/logcat-crash.txt" 2>&1 || true
verdict PASS crash "$out/logcat-all.txt" "$out/logcat-crash.txt" "$package" "$starts"
if grep -qF "phone: the padding of the system bars is set" "$out/logcat-all.txt"; then
  note PASS "the log has the padding line: $(grep -F "phone: the padding of the system bars is set" "$out/logcat-all.txt" | head -n 1 | sed 's/.*phone: /phone: /')"
else
  note FAIL "the log has no padding line of mobile/plugins/insets"
fi
if grep -qF "phone: the padding of the system bars was not set" "$out/logcat-all.txt"; then
  note FAIL "the log has \"the padding of the system bars was not set\""
else
  note PASS "the log has no \"the padding of the system bars was not set\""
fi
# The listener of mobile/plugins/insets saw the keyboard.
grep -F "phone: the padding of the system bars is set" "$out/logcat-all.txt" | sed 's/.*phone: /phone: /' > "$out/padding-lines.txt" || true
if grep -qE 'ime=[1-9]' "$out/padding-lines.txt"; then
  note PASS "the padding followed the keyboard: $(grep -E 'ime=[1-9]' "$out/padding-lines.txt" | head -n 1)"
else
  note FAIL "no padding line has the keyboard (ime=0 in each line)"
fi

if [ "$failed" -ne 0 ]; then
  echo "android-screen-checks: FAIL" >&2
  exit 1
fi
echo "android-screen-checks: each check passed"
