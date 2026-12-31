#!/usr/bin/env bash
# Install a debug build of the phone app with the mock computer on a running
# Android emulator, start it, and fail unless a room draws
# (docs/design-phone.md, sections 20.3 and 21.3). mobile.yml runs it.
#
#   launch-android.sh <app.apk> <out folder> <room name> <message text>
#
# The proof is the text on the screen, not a wait of a fixed time: the
# accessibility tree of the screen (`uiautomator dump`) holds the text that
# the webview draws. First the list of rooms must show <room name>, which
# comes from the recorded answers of the mock computer
# (mobile/src-tauri/fixtures/computer.json). Then the script taps that room,
# and the room must show <message text>, a message of the same answers. So
# the webview runs the UI under the strict policy of the app, the UI calls the
# Rust of the phone, and the Rust gets the answers from the mock computer.
#
# The out folder gets the two screenshots, the two screen trees and the log of
# the app process. The data is the invented data of the recorded answers.
set -euo pipefail
trap 'echo "launch-android: line $LINENO exited $?: $BASH_COMMAND" >&2' ERR

apk=${1:?usage: launch-android.sh <app.apk> <out folder> <room name> <message text>}
out=${2:?usage: launch-android.sh <app.apk> <out folder> <room name> <message text>}
room=${3:?usage: launch-android.sh <app.apk> <out folder> <room name> <message text>}
message=${4:?usage: launch-android.sh <app.apk> <out folder> <room name> <message text>}
package=dev.aichatrooms.phone
mkdir -p "$out"

# The screen tree, into "$out/$1.xml". A dump can fail while the screen
# changes: the caller tries again.
dump() {
  adb shell uiautomator dump /sdcard/window.xml > /dev/null 2>&1 &&
    adb pull /sdcard/window.xml "$out/$1.xml" > /dev/null 2>&1
}

# Waits until the screen tree has the text $2, at most $3 seconds. The tree
# is saved as "$out/$1.xml".
wait_for_text() {
  local name=$1 text=$2 limit=$3 waited=0
  while [ "$waited" -lt "$limit" ]; do
    if dump "$name" && grep -qF -- "$text" "$out/$name.xml"; then
      echo "launch-android: the screen shows \"$text\" after about $waited s"
      return 0
    fi
    if ! adb shell pidof "$package" > /dev/null; then
      echo "launch-android: the app process stopped" >&2
      return 1
    fi
    sleep 3
    waited=$((waited + 3))
  done
  echo "launch-android: the screen did not show \"$text\" in $limit s" >&2
  return 1
}

# The log of the app process. Tauri gives the standard output of the Rust of
# the phone to logcat (tag RustStdoutStderr), so the log must show the key of
# the phone and the link to the mock computer.
check_log() {
  local pid
  if ! pid=$(adb shell pidof "$package"); then
    adb logcat -d -b crash > "$out/logcat-crash.txt" || true
    echo "launch-android: the app process stopped" >&2
    return 1
  fi
  adb logcat -d --pid="$pid" > "$out/logcat.txt"
  local line
  for line in "phone: the device key is ready" "remote link state=connected"; do
    if ! grep -qF -- "$line" "$out/logcat.txt"; then
      echo "launch-android: the log of the app has no line \"$line\"" >&2
      return 1
    fi
  done
  echo "launch-android: the log has the key of the phone and the link to the mock computer"
}

# -g grants the runtime permissions at the install. Else the question of
# Android about notifications (the app asks after the start) covers the
# app, and the screen tree holds only that question.
adb install -r -g "$apk"
# A large log buffer: android-screen-checks.sh counts the starts of the app
# process in the whole log at the end (run 52965005346 wrote about 1 MB).
adb logcat -G 16M || true
adb logcat -c
adb shell am start -W -n "$package/.MainActivity"

status=0
if wait_for_text rooms "$room" 240; then
  # Let the first paint end, so that the screenshot shows the drawn list.
  sleep 3
  adb exec-out screencap -p > "$out/android-rooms.png"
  # The centre of the bounds of the first node whose text starts with the
  # room name (the button of a room has the text "<name> , <state>"). A
  # webview gives a text as `text` or as `content-desc`. The room name is a
  # plain text of the recorded answers, with no character that grep -E reads.
  bounds=$(grep -oE "(text|content-desc)=\"$room[^\"]*\"[^>]*bounds=\"\[[0-9]+,[0-9]+\]\[[0-9]+,[0-9]+\]\"" "$out/rooms.xml" |
    head -n 1 | grep -oE '\[[0-9]+,[0-9]+\]\[[0-9]+,[0-9]+\]' || true)
  if [ -z "$bounds" ]; then
    echo "launch-android: the screen tree has no bounds for the room \"$room\"" >&2
    status=1
  else
    read -r x1 y1 x2 y2 <<< "$(tr -c '0-9' ' ' <<< "$bounds")"
    adb shell input tap $(((x1 + x2) / 2)) $(((y1 + y2) / 2))
    if wait_for_text room "$message" 120; then
      sleep 3
    else
      status=1
    fi
    adb exec-out screencap -p > "$out/android-room.png"
  fi
else
  status=1
  adb exec-out screencap -p > "$out/android-rooms.png" || true
fi
check_log || status=1
# The checks of the screen (insets, keyboard, Home, turns, dark mode, cutout;
# android-screen-checks.sh), only after the room drew.
if [ "$status" -eq 0 ]; then
  "$(dirname "$0")/android-screen-checks.sh" "$out" "$package" "$room" "$message" || status=1
fi
if [ "$status" -ne 0 ]; then
  echo "launch-android: FAIL" >&2
  exit 1
fi
echo "launch-android: the list of rooms and the room drew"
