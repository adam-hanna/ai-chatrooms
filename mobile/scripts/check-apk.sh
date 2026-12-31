#!/usr/bin/env bash
# Check the unsigned release .apk of `tauri android build --apk --target
# aarch64` (docs/design-phone.md, section 20.1). mobile.yml and the job
# `android` of release.yml run it.
#
#   check-apk.sh <app.apk> <version>
#
# The .apk must have the package name of the phone app, the version name
# <version> (the version of tauri.conf.json, which is the version of the
# desktop app: scripts/release-version.mjs), no `debuggable` flag, the
# library of the app for arm64, and one THIRD-PARTY-NOTICES.txt of the target
# aarch64-linux-android whose whole text is in that library (#611,
# scripts/check-phone-notices.mjs; it needs node). It uses aapt2 of the newest
# build-tools of the Android SDK.
set -euo pipefail
trap 'echo "check-apk: line $LINENO exited $?: $BASH_COMMAND" >&2' ERR

apk=${1:?usage: check-apk.sh <app.apk> <version>}
version=${2:?usage: check-apk.sh <app.apk> <version>}
package=dev.aichatrooms.phone

if [ ! -f "$apk" ]; then
  echo "check-apk: no .apk at $apk" >&2
  exit 1
fi
echo "check-apk: $apk ($(wc -c < "$apk" | tr -d ' ') bytes)"

sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}
tools=$(find "$sdk/build-tools" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n 1)
if [ -z "$tools" ] || [ ! -x "$tools/aapt2" ]; then
  echo "check-apk: no aapt2 in the build-tools of the Android SDK ($sdk)" >&2
  exit 1
fi
badging=$("$tools/aapt2" dump badging "$apk")
line=$(grep -m 1 '^package:' <<< "$badging")
echo "check-apk: $line"
name=$(sed -E "s/.* name='([^']*)'.*/\1/" <<< "$line")
found=$(sed -E "s/.* versionName='([^']*)'.*/\1/" <<< "$line")
if [ "$name" != "$package" ]; then
  echo "check-apk: the .apk has the package name $name, not $package" >&2
  exit 1
fi
if [ "$found" != "$version" ]; then
  echo "check-apk: the .apk has the version name $found, not $version" >&2
  exit 1
fi
if grep -q '^application-debuggable' <<< "$badging"; then
  echo "check-apk: the .apk is debuggable: a release .apk must not be" >&2
  exit 1
fi
# The list goes into a variable first: under pipefail, `grep -q` behind a pipe
# can stop unzip with SIGPIPE and fail the check of a good file.
listing=$(unzip -l "$apk")
if ! grep -q 'lib/arm64-v8a/' <<< "$listing"; then
  echo "check-apk: the .apk has no library for arm64" >&2
  exit 1
fi
echo "check-apk: $package, version $found, not debuggable, with the library for arm64"

# The licence notices (#611): the file of mobile/src-tauri/tauri.notices.conf.json
# in the .apk, and its text in the library, for the screen "This phone".
check=$(dirname "$0")/../../scripts/check-phone-notices.mjs
if ! notices=$(awk '{print $NF}' <<< "$listing" | node "$check" --pick); then
  echo "check-apk: the .apk does not hold exactly one THIRD-PARTY-NOTICES.txt" >&2
  exit 1
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
library=lib/arm64-v8a/libaichatrooms_phone.so
unzip -q "$apk" "$notices" "$library" -d "$work"
if ! node "$check" "$work/$notices" "$work/$library" aarch64-linux-android; then
  echo "check-apk: the licence notices of the .apk fail their check" >&2
  exit 1
fi
echo "check-apk: the licence notices are at $notices and in $library"

# The Android libraries (#611): the init script of the release build
# (android-libraries.init.gradle) wrote the resolved classpath before the
# build, and it is still the reviewed list. No list means that the check did
# not run in this build.
libraries=$(dirname "$0")/../src-tauri/target/android-libraries.txt
if [ ! -s "$libraries" ] || [ "$libraries" -nt "$apk" ]; then
  echo "check-apk: no list of the Android libraries from before the .apk at $libraries: the build did not run android-libraries.init.gradle" >&2
  exit 1
fi
node "$(dirname "$0")/../../scripts/android-libraries.mjs" --check "$libraries"
