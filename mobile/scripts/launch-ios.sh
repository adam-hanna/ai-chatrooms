#!/usr/bin/env bash
# Start an iPhone simulator, install a debug build of the phone app with the
# mock computer, start it, and fail unless the phone connects to the mock
# computer and keeps running (docs/design-phone.md, sections 20.3 and 21.3).
# mobile.yml runs it.
#
#   launch-ios.sh <AI Chatrooms.app> <out folder>
#
# The proof is the log of the app, not a wait of a fixed time. The Rust of the
# phone writes its log lines to the standard output, and `simctl launch
# --stdout` keeps them in a file. The script waits for "phone: the device key
# is ready" and for the link state "connected" with the mock computer. The
# simulator has no tool that reads the text of the screen (as `uiautomator`
# on Android does), so that a room draws shows only in the screenshot, which
# a person looks at. The app must still run after the screenshot.
#
# The out folder gets the screenshot and the log of the app. The data is the
# invented data of the recorded answers (mobile/src-tauri/fixtures/computer.json).
set -euo pipefail
trap 'echo "launch-ios: line $LINENO exited $?: $BASH_COMMAND" >&2' ERR

app=${1:?usage: launch-ios.sh <app> <out folder>}
out=${2:?usage: launch-ios.sh <app> <out folder>}
bundle=dev.aichatrooms.phone
mkdir -p "$out"
log="$out/app-log.txt"

# The newest iPhone of the newest iOS runtime of the runner.
device=$(xcrun simctl list devices available -j | python3 -c '
import json, sys
runtimes = json.load(sys.stdin)["devices"]
phones = [
    device
    for runtime, devices in sorted(runtimes.items())
    if "iOS" in runtime
    for device in devices
    if device["name"].startswith("iPhone")
]
print(phones[-1]["udid"] if phones else "")')
if [ -z "$device" ]; then
  echo "launch-ios: the runner has no iPhone simulator" >&2
  exit 1
fi
xcrun simctl boot "$device" || true
xcrun simctl bootstatus "$device" -b
xcrun simctl install "$device" "$app"
xcrun simctl launch --terminate-running-process --stdout="$log" --stderr="$log" "$device" "$bundle"

waited=0
until grep -q "phone: the device key is ready" "$log" 2> /dev/null &&
  grep -q "remote link.*connected" "$log" 2> /dev/null; do
  if [ "$waited" -ge 180 ]; then
    echo "launch-ios: no key and no connection to the mock computer in 180 s" >&2
    xcrun simctl io "$device" screenshot "$out/ios.png" || true
    exit 1
  fi
  sleep 3
  waited=$((waited + 3))
done
echo "launch-ios: the phone connected to the mock computer after about $waited s"
# Let the UI read the answers and draw the list of rooms.
sleep 15
xcrun simctl io "$device" screenshot "$out/ios.png"
if ! xcrun simctl spawn "$device" launchctl list | grep -q "$bundle"; then
  echo "launch-ios: the app stopped after its start" >&2
  exit 1
fi
if grep -q "phone: the app did not start\|phone: the app stopped with an error" "$log"; then
  echo "launch-ios: the app logged an error at its start" >&2
  exit 1
fi
echo "launch-ios: the app runs with the mock computer"
