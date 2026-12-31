#!/usr/bin/env bash
# Start an iPhone simulator, install a debug build of the phone app with the
# mock computer, start it, and fail unless the phone connects to the mock
# computer, keeps running and draws the list of rooms (docs/design-phone.md,
# sections 20.3 and 21.3). mobile.yml runs it.
#
#   launch-ios.sh <AI Chatrooms.app> <out folder> <room name>
#
# Two proofs, as on Android (launch-android.sh):
# - The log of the app. On iOS, Tauri moves the standard output of the Rust
#   to its Swift `Logger`, which writes to the system log with the subsystem
#   dev.aichatrooms.phone and the category app (tauri `log_stdout`). The file
#   of `simctl launch --stdout` thus stays empty. The script reads the system
#   log of the simulator and waits for "phone: the device key is ready" and
#   "remote link state=connected". (The `Logger` writes only when the Swift
#   code of Tauri is built in its debug configuration: the profile lines of
#   mobile/src-tauri/Cargo.toml.)
# - The text on the screen. The simulator has no tool that reads the text of
#   the screen (as `uiautomator` on Android does), so mobile/scripts/ocr.swift
#   reads the screenshot with the Vision framework of macOS. The screen must
#   show <room name>, a room of the recorded answers of the mock computer.
#
# A third proof, for the camera scan of the pairing code (#613): the app gets
# the camera permission of the simulator and AICHATROOMS_SCAN_PROBE=1, so it
# runs one scan at its start (`camera::probe`). The simulator has no camera,
# so the log must say that the scan gave no code, the way to the typed code,
# and the app must keep running. A tap on "Scan the code" runs the same scan.
# At the end, one more start with no camera permission records the camera
# question of iOS (it fails nothing).
#
# A fourth proof, for the return of the app (#646): a trip to the Settings app
# of the simulator and back. With the scene manifest of Info.ios.plist, tao
# sends `Focused(true)` at "did become active". So the log must show
# `Suspended`, then `Resumed`, then `Focused(true)`, and the screen must show
# <room name> again: on iOS only `Focused(true)` takes the cover of the app
# lock off (mobile/src-tauri/src/returns.rs). The simulator cannot
# open Control Center, so only a real iPhone shows the event after a system
# sheet (docs/design-phone.md, section 24).
#
# Each start sets AICHATROOMS_NO_NOTICE_QUESTION=1: the mock build then asks
# no question about notifications. Nobody answers it on the simulator, and
# while it shows, iOS keeps the app not active (the fourth proof needs an
# active app) and the cover can hide the screen of the first proof.
#
# The out folder gets the screenshot, the text that OCR read and the log of the
# app. On a failure it also gets the system log of the simulator for the app
# and the crash reports of the app. The data is the invented data of the
# recorded answers (mobile/src-tauri/fixtures/computer.json).
set -euo pipefail
trap 'echo "launch-ios: line $LINENO exited $?: $BASH_COMMAND" >&2' ERR

usage="usage: launch-ios.sh <app> <out folder> <room name>"
app=${1:?$usage}
out=${2:?$usage}
room=${3:?$usage}
bundle=dev.aichatrooms.phone
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out"
out=$(cd "$out" && pwd)
log="$out/app-log.txt"
echo "launch-ios: the app is $(du -sk "$app" | cut -f 1) KB"

# The lines of the app in the system log of the simulator, into "$log". Only
# the process of this launch ($pid): a line of an earlier try does not count.
read_log() {
  xcrun simctl spawn "$device" log show --last 10m --style compact \
    --predicate "subsystem == \"dev.aichatrooms.phone\" AND category == \"app\" AND processIdentifier == $pid" \
    > "$log" 2>&1 || true
}

# When the start fails: the system log of the simulator for the app, the
# crash reports of the app and a screenshot, into the out folder.
diagnose() {
  xcrun simctl io "$device" screenshot "$out/ios.png" || true
  xcrun simctl spawn "$device" log show --last 10m --style compact \
    --predicate 'process == "AI Chatrooms" OR eventMessage CONTAINS "dev.aichatrooms.phone"' \
    > "$out/simulator-log.txt" 2>&1 || true
  find "$HOME/Library/Logs/DiagnosticReports" -name 'AI Chatrooms*' \
    -exec cp {} "$out/" \; 2> /dev/null || true
  tail -n 40 "$out/simulator-log.txt" 2> /dev/null || true
}

# An iPhone of the newest iOS runtime of the runner (runtime keys such as
# com.apple.CoreSimulator.SimRuntime.iOS-18-5, compared as numbers). Of its
# iPhones, the last one in the list of simctl.
devices=$(xcrun simctl list devices available -j)
device=$(python3 -c '
import json, re, sys
runtimes = json.loads(sys.argv[1])["devices"]
def version(key):
    match = re.search(r"iOS-([0-9-]+)$", key)
    return [int(part) for part in match.group(1).split("-")] if match else []
best = []
for key in sorted((key for key in runtimes if "iOS" in key), key=version):
    phones = [d for d in runtimes[key] if d["name"].startswith("iPhone")]
    if phones:
        best = phones
print(best[-1]["udid"] + " " + best[-1]["name"] if best else "")' "$devices")
if [ -z "$device" ]; then
  echo "launch-ios: the runner has no iPhone simulator" >&2
  exit 1
fi
echo "launch-ios: the simulator ${device#* }"
device=${device%% *}
xcrun simctl boot "$device" || true
xcrun simctl bootstatus "$device" -b
xcrun simctl install "$device" "$app"
# The camera permission before the start, so that the scan probe asks no
# question that nobody can answer.
xcrun simctl privacy "$device" grant camera "$bundle"
# A launch right after the first boot can be refused while SpringBoard
# starts ("denied by service delegate (SBMainWorkspace)"): try again.
# simctl prints "<bundle>: <process ID>".
launched=no
for attempt in 1 2 3; do
  sleep 10
  if started=$(SIMCTL_CHILD_AICHATROOMS_NO_NOTICE_QUESTION=1 SIMCTL_CHILD_AICHATROOMS_SCAN_PROBE=1 xcrun simctl launch --terminate-running-process "$device" "$bundle"); then
    echo "$started"
    launched=yes
    break
  fi
  echo "launch-ios: the launch failed (attempt $attempt of 3)" >&2
done
if [ "$launched" != yes ]; then
  diagnose
  echo "launch-ios: the simulator did not start the app" >&2
  exit 1
fi
pid=$(sed -n "s/^$bundle: \([0-9][0-9]*\)\$/\1/p" <<< "$started" | tail -n 1)
if [ -z "$pid" ]; then
  echo "launch-ios: simctl launch gave no process ID" >&2
  diagnose
  exit 1
fi

waited=0
while :; do
  read_log
  if grep -qF "phone: the device key is ready" "$log" &&
    grep -qF "remote link state=connected" "$log"; then
    break
  fi
  if [ "$waited" -ge 180 ]; then
    echo "launch-ios: the system log has no key line and no connection to the mock computer after 180 s" >&2
    diagnose
    exit 1
  fi
  sleep 5
  waited=$((waited + 5))
done
echo "launch-ios: the log has the key of the phone and the link to the mock computer (after about $waited s)"

# Let the UI read the answers and draw the list of rooms.
sleep 15
xcrun simctl io "$device" screenshot "$out/ios.png"
running=$(xcrun simctl spawn "$device" launchctl list)
if ! grep -qF "$bundle" <<< "$running"; then
  echo "launch-ios: the app stopped after its start" >&2
  diagnose
  exit 1
fi
read_log
if grep -qE "phone: the app did not start|phone: the app stopped with an error" "$log"; then
  echo "launch-ios: the app logged an error at its start" >&2
  exit 1
fi

if ! swift "$here/ocr.swift" "$out/ios.png" > "$out/ocr.txt" 2> "$out/ocr-error.txt"; then
  cat "$out/ocr-error.txt" >&2
  echo "launch-ios: OCR of the screenshot failed" >&2
  exit 1
fi
if ! grep -qF -- "$room" "$out/ocr.txt"; then
  echo "launch-ios: the screenshot does not show \"$room\". OCR read:" >&2
  cat "$out/ocr.txt" >&2
  exit 1
fi
echo "launch-ios: the screen shows \"$room\""

# The end of the probe: from its file in the temporary folder of the app
# (`camera::PROBE_FILE`), else from the system log. The system log can cut a
# line of the app, when several lines come in one read of the stdout pipe of
# Tauri; the file has the whole line.
probe_end="phone: scan probe: unavailable: No code was read. Type the code that the computer shows."
probe_file=""
if data=$(xcrun simctl get_app_container "$device" "$bundle" data 2> /dev/null); then
  probe_file=$(find "$data" -name aichatrooms-scan-probe.txt -type f 2> /dev/null | head -n 1)
fi
read_log
if [ -n "$probe_file" ] && grep -qxF -- "$probe_end" "$probe_file"; then
  cp "$probe_file" "$out/scan-probe.txt"
  echo "launch-ios: the file of the app has the end of the scan probe"
elif ! grep -qF -- "$probe_end" "$log"; then
  echo "launch-ios: the log has no end of the scan probe with the way to the typed code. The lines of the probe:" >&2
  grep -F "phone: scan probe" "$log" >&2 || true
  diagnose
  exit 1
fi
echo "launch-ios: the scan probe ended with no code and the way to the typed code, and the app runs"
echo "launch-ios: the app runs with the mock computer and the list of rooms drew"

# The fourth proof: the trip to the Settings app and back (#646). simctl
# launch of a running app brings it to the front with the same process.
if ! xcrun simctl launch "$device" com.apple.Preferences; then
  echo "launch-ios: the simulator did not start its Settings app" >&2
  diagnose
  exit 1
fi
sleep 5
back=$(xcrun simctl launch "$device" "$bundle")
echo "$back"
if [ "$(sed -n "s/^$bundle: \([0-9][0-9]*\)\$/\1/p" <<< "$back" | tail -n 1)" != "$pid" ]; then
  echo "launch-ios: the app did not come back with the same process" >&2
  diagnose
  exit 1
fi
# The line number of the last match of $1 in "$log", or 0.
last_line() {
  grep -nF -- "$1" "$log" | tail -n 1 | cut -d: -f1 | grep . || echo 0
}
waited=0
while :; do
  read_log
  away=$(last_line "phone: window event: Suspended")
  resumed=$(last_line "phone: window event: Resumed")
  active=$(last_line "phone: window event: Focused(true)")
  if [ "$away" -gt 0 ] && [ "$resumed" -gt "$away" ] && [ "$active" -gt "$resumed" ]; then
    break
  fi
  if [ "$waited" -ge 30 ]; then
    echo "launch-ios: after the trip, the log has no Suspended, then Resumed, then Focused(true). The window events:" >&2
    grep -F "phone: window event" "$log" >&2 || true
    diagnose
    exit 1
  fi
  sleep 5
  waited=$((waited + 5))
done
echo "launch-ios: after the trip, the log has Suspended, then Resumed, then Focused(true)"
sleep 5
xcrun simctl io "$device" screenshot "$out/ios-back.png"
if ! swift "$here/ocr.swift" "$out/ios-back.png" > "$out/ocr-back.txt" 2> "$out/ocr-error.txt"; then
  cat "$out/ocr-error.txt" >&2
  echo "launch-ios: OCR of the screenshot after the trip failed" >&2
  exit 1
fi
if ! grep -qF -- "$room" "$out/ocr-back.txt"; then
  echo "launch-ios: after the trip, the screenshot does not show \"$room\". OCR read:" >&2
  cat "$out/ocr-back.txt" >&2
  exit 1
fi
echo "launch-ios: after the trip, the screen shows \"$room\" again"

# One more scan, only for the record (#613): it fails nothing. The camera
# permission is reset, so the scan probe asks the camera question of iOS,
# which nobody answers. Then simctl gives the permission while the question
# shows. The output shows the text on the screen and the window events and
# the scan probe lines of the log.
record_question() {
  xcrun simctl privacy "$device" reset camera "$bundle" || return 0
  local again
  again=$(SIMCTL_CHILD_AICHATROOMS_NO_NOTICE_QUESTION=1 SIMCTL_CHILD_AICHATROOMS_SCAN_PROBE=1 xcrun simctl launch --terminate-running-process "$device" "$bundle") || return 0
  pid=$(sed -n "s/^$bundle: \([0-9][0-9]*\)\$/\1/p" <<< "$again" | tail -n 1)
  if [ -z "$pid" ]; then
    return 0
  fi
  sleep 30
  xcrun simctl io "$device" screenshot "$out/ios-question.png" || return 0
  swift "$here/ocr.swift" "$out/ios-question.png" > "$out/ocr-question.txt" 2> /dev/null || true
  xcrun simctl privacy "$device" grant camera "$bundle" || true
  sleep 20
  read_log
  echo "launch-ios: record: the screen 30 s after the start with no camera permission (OCR):"
  cat "$out/ocr-question.txt" 2> /dev/null || true
  echo "launch-ios: record: the window events and the scan probe in the log (the permission given by simctl 30 s after the start):"
  grep -E "phone: (window event|scan probe)" "$log" || echo "launch-ios: record: no such line"
}
record_question
