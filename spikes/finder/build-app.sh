#!/bin/sh
# Build the app bundle of spike #33: spikes/target/SpikeFinder.app
#
# The bundle has no window (LSUIElement). A GUI start gives it no arguments
# and no shell environment, so this script writes the settings to
# Contents/Resources/spike-finder.conf.
#
# Usage: finder/build-app.sh [--label <name>] [--turns none|long-lived|per-turn]
#                            [--sign none|adhoc] [--codex-model <model>]
#                            [--claude-model <model>] [--turn-env probe|app]
#
#   --label   A name for the log file: logs/finder-<label>-<time>.log
#   --turns   none: spend no turn (default). long-lived or per-turn: one real
#             turn for each CLI on your subscription, in that process model.
#   --sign    none: only the signature that the linker makes (default).
#             adhoc: `codesign --sign -` on the bundle.
#   --codex-model  The model for the Codex turn. Empty: your default model.
#   --claude-model The model for the Claude Code turn. Default: haiku.
#   --turn-env  probe: the turns get the environment of the login-shell probe
#               (default). app: the turns get the environment of the app.
set -eu

spikes=$(cd "$(dirname "$0")/.." && pwd)
label=finder
turns=none
sign=none
codex_model=
claude_model=haiku
turn_env=probe

while [ $# -gt 0 ]; do
  case "$1" in
    --label) label=$2; shift 2 ;;
    --turns) turns=$2; shift 2 ;;
    --sign) sign=$2; shift 2 ;;
    --codex-model) codex_model=$2; shift 2 ;;
    --claude-model) claude_model=$2; shift 2 ;;
    --turn-env) turn_env=$2; shift 2 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

cargo build --manifest-path "$spikes/Cargo.toml" -p spike-finder

app="$spikes/target/SpikeFinder.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$spikes/logs"
cp "$spikes/target/debug/spike-finder" "$app/Contents/MacOS/spike-finder"

cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>SpikeFinder</string>
  <key>CFBundleIdentifier</key><string>dev.agentrooms.spike-finder</string>
  <key>CFBundleExecutable</key><string>spike-finder</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>CFBundleShortVersionString</key><string>0.0.0</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
</dict>
</plist>
PLIST

cat > "$app/Contents/Resources/spike-finder.conf" <<CONF
label=$label
log_dir=$spikes/logs
turns=$turns
claude_model=$claude_model
codex_model=$codex_model
turn_env=$turn_env
CONF

case "$sign" in
  adhoc) codesign --force --sign - "$app" ;;
  none) ;;
  *) echo "unknown --sign value: $sign" >&2; exit 2 ;;
esac

echo "bundle: $app"
echo "settings: label=$label turns=$turns sign=$sign turn_env=$turn_env"
echo "log: $spikes/logs/finder-$label-<time>.log"
