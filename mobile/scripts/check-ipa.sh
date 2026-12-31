#!/usr/bin/env bash
# Check the .ipa of `tauri ios build --no-sign` (docs/design-phone.md, section
# 20.2), and copy it to its release name. mobile.yml and the job `ios` of
# release.yml run it.
#
#   check-ipa.sh <build folder> [<copy to>] [<version>]
#
# The build folder must hold exactly one .ipa. The .ipa must hold
# Payload/<app>.app with its Info.plist, with the identifier of the phone app
# and the iPhone platform, and with no provisioning profile: the user signs
# the app with their own Apple ID, and a profile in the file would hold
# account data. The app must hold one THIRD-PARTY-NOTICES.txt of the target
# aarch64-apple-ios whose whole text is in its program (#611,
# scripts/check-phone-notices.mjs; it needs node). With <version> (an empty <copy to> copies nothing), the app
# must have that version, with no pre-release part: iOS allows only
# MAJOR.MINOR.PATCH in CFBundleShortVersionString, so the Tauri CLI drops
# the "-rc.1" of 0.2.0-rc.1.
set -euo pipefail
trap 'echo "check-ipa: line $LINENO exited $?: $BASH_COMMAND" >&2' ERR

build=${1:?usage: check-ipa.sh <build folder> [<copy to>] [<version>]}
copy=${2:-}
expected=${3:-}
bundle=dev.aichatrooms.phone

# find, not a ** glob: the bash of macOS is 3.2, with no globstar.
ipas=()
while IFS= read -r found; do ipas+=("$found"); done < <(find "$build" -type f -name '*.ipa')
if [ "${#ipas[@]}" -ne 1 ]; then
  echo "check-ipa: the iOS build made ${#ipas[@]} .ipa files. Expected one." >&2
  exit 1
fi
ipa=${ipas[0]}
echo "check-ipa: $ipa ($(wc -c < "$ipa" | tr -d ' ') bytes)"

work=$(mktemp -d)
cleanup() {
  rm -rf "$work"
}
trap cleanup EXIT
unzip -q "$ipa" -d "$work"
apps=()
while IFS= read -r found; do apps+=("$found"); done < <(find "$work/Payload" -maxdepth 1 -type d -name '*.app')
if [ "${#apps[@]}" -ne 1 ] || [ ! -f "${apps[0]}/Info.plist" ]; then
  echo "check-ipa: the .ipa does not hold exactly one Payload/<app>.app with an Info.plist" >&2
  exit 1
fi
app=${apps[0]}
identifier=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Info.plist")
if [ "$identifier" != "$bundle" ]; then
  echo "check-ipa: the app has the identifier $identifier, not $bundle" >&2
  exit 1
fi
platforms=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleSupportedPlatforms' "$app/Info.plist")
if ! grep -q 'iPhoneOS' <<< "$platforms"; then
  echo "check-ipa: the app is not built for the iPhone (CFBundleSupportedPlatforms: $platforms)" >&2
  exit 1
fi
if [ -e "$app/embedded.mobileprovision" ]; then
  echo "check-ipa: the app holds a provisioning profile" >&2
  exit 1
fi
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Info.plist")
if [ -n "$expected" ] && [ "$version" != "${expected%%-*}" ]; then
  echo "check-ipa: the app has the version $version, not ${expected%%-*}" >&2
  exit 1
fi
echo "check-ipa: $(basename "$app"), $identifier, version $version, for the iPhone, no provisioning profile"
# The licence notices (#611): the file of mobile/src-tauri/tauri.notices.conf.json
# in the app, and its text in the program, for the screen "This phone".
notices=()
while IFS= read -r found; do notices+=("$found"); done < <(find "$app" -type f -name THIRD-PARTY-NOTICES.txt)
program=$app/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Info.plist")
if [ "${#notices[@]}" -ne 1 ] ||
  ! node "$(dirname "$0")/../../scripts/check-phone-notices.mjs" "${notices[0]}" "$program" aarch64-apple-ios; then
  echo "check-ipa: the app does not hold exactly one THIRD-PARTY-NOTICES.txt (found ${#notices[@]}) with its text in the program" >&2
  exit 1
fi
echo "check-ipa: the licence notices are at ${notices[0]#"$work/"} and in the program"
# Information only: the signature state of the app.
codesign -dv "$app" 2>&1 | sed 's/^/check-ipa: codesign: /' || true

if [ -n "$copy" ]; then
  mkdir -p "$(dirname "$copy")"
  cp "$ipa" "$copy"
  echo "check-ipa: copied to $copy"
fi
