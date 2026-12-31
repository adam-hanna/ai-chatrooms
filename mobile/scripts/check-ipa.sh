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
# account data. The Info.plist must hold the camera text of
# mobile/src-tauri/Info.ios.plist (NSCameraUsageDescription): iOS stops the
# app at the camera scan when the text is missing (#613). The app must hold
# one THIRD-PARTY-NOTICES.txt of the target aarch64-apple-ios whose whole
# text is in its program (#611, scripts/check-phone-notices.mjs; it needs
# node). With <version> (an empty <copy to> copies nothing), the app
# must have that version, with no pre-release part: iOS allows only
# MAJOR.MINOR.PATCH in CFBundleShortVersionString, so the Tauri CLI drops
# the "-rc.1" of 0.2.0-rc.1.
set -euo pipefail
trap 'echo "check-ipa: line $LINENO exited $?: $BASH_COMMAND" >&2' ERR

build=${1:?usage: check-ipa.sh <build folder> [<copy to>] [<version>]}
copy=${2:-}
expected=${3:-}
bundle=dev.aichatrooms.phone
here=$(cd "$(dirname "$0")" && pwd)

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
camera_text=$(/usr/libexec/PlistBuddy -c 'Print :NSCameraUsageDescription' "$here/../src-tauri/Info.ios.plist")
camera=$(/usr/libexec/PlistBuddy -c 'Print :NSCameraUsageDescription' "$app/Info.plist" 2> /dev/null || true)
if [ -z "$camera_text" ] || [ "$camera" != "$camera_text" ]; then
  echo "check-ipa: the app does not hold the camera text of Info.ios.plist (NSCameraUsageDescription: \"$camera\")" >&2
  exit 1
fi
# The scene manifest of Info.ios.plist, with one scene (#646). With no
# manifest, iOS gives the app no event when it is active again after Control
# Center, and the cover of the app lock stays.
scenes=$(/usr/libexec/PlistBuddy -c 'Print :UIApplicationSceneManifest:UIApplicationSupportsMultipleScenes' "$app/Info.plist" 2> /dev/null || true)
if [ "$scenes" != "false" ]; then
  echo "check-ipa: the app does not hold the scene manifest of Info.ios.plist with one scene (UIApplicationSupportsMultipleScenes: \"$scenes\")" >&2
  exit 1
fi
echo "check-ipa: the app holds the scene manifest with one scene"
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Info.plist")
if [ -n "$expected" ] && [ "$version" != "${expected%%-*}" ]; then
  echo "check-ipa: the app has the version $version, not ${expected%%-*}" >&2
  exit 1
fi
echo "check-ipa: $(basename "$app"), $identifier, version $version, for the iPhone, no provisioning profile, with the camera text"
# The licence notices (#611): the file of mobile/src-tauri/tauri.notices.conf.json
# in the app, and its text in the program, for the screen "This phone".
check=$(dirname "$0")/../../scripts/check-phone-notices.mjs
program=$app/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Info.plist")
if ! notices=$(find "$app" -type f | node "$check" --pick) ||
  ! node "$check" "$notices" "$program" aarch64-apple-ios; then
  echo "check-ipa: the app does not hold exactly one THIRD-PARTY-NOTICES.txt with its text in the program" >&2
  exit 1
fi
echo "check-ipa: the licence notices are at ${notices#"$work/"} and in the program"
# Information only: the signature state of the app.
codesign -dv "$app" 2>&1 | sed 's/^/check-ipa: codesign: /' || true

if [ -n "$copy" ]; then
  mkdir -p "$(dirname "$copy")"
  cp "$ipa" "$copy"
  echo "check-ipa: copied to $copy"
fi
