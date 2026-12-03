#!/bin/sh
# Start the binary of the bundle one time as a launchd job in the GUI domain
# of the user, wait for the end of its log, and remove the job.
#
# The job file is a temporary file. Nothing goes into ~/Library/LaunchAgents.
# launchd gives the job its own environment: the job file sets no variable,
# and the environment of this shell does not reach the job.
#
# Run finder/build-app.sh first. Usage: finder/run-launchd.sh
set -eu

spikes=$(cd "$(dirname "$0")/.." && pwd)
app="$spikes/target/SpikeFinder.app"
bin="$app/Contents/MacOS/spike-finder"
[ -x "$bin" ] || { echo "no bundle. Run finder/build-app.sh first" >&2; exit 1; }

label="dev.agentrooms.spike-finder.$$"
domain="gui/$(id -u)"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/agentrooms-spike33-XXXXXX")
plist="$tmp/$label.plist"
conf_label=$(sed -n 's/^label=//p' "$app/Contents/Resources/spike-finder.conf")
marker="$tmp/start"
: > "$marker"

cat > "$plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$label</string>
  <key>ProgramArguments</key><array><string>$bin</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
PLIST

cleanup() {
  launchctl bootout "$domain/$label" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

launchctl bootstrap "$domain" "$plist"
echo "job: $domain/$label"

# Wait for the line DONE in a log file that is newer than the start.
log=
i=0
while [ $i -lt 300 ]; do
  log=$(find "$spikes/logs" -name "finder-$conf_label-*.log" -newer "$marker" 2>/dev/null | head -1)
  if [ -n "$log" ] && grep -q '^DONE$' "$log"; then break; fi
  sleep 1
  i=$((i + 1))
done

cleanup
trap - EXIT
if launchctl print "$domain/$label" >/dev/null 2>&1; then
  echo "WARNING: the job $label is still loaded" >&2
else
  echo "job removed: launchctl print finds no $label"
fi
if [ -n "$log" ]; then echo "log: $log"; else echo "no log file after 300 s" >&2; exit 1; fi
