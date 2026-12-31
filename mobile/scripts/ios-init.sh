#!/usr/bin/env bash
# Makes the Xcode project of the phone app and links libresolv into the app.
#
#   mobile/scripts/ios-init.sh <path of the Tauri CLI>
#
# It runs `tauri ios init --ci` in mobile/, then adds `- sdk: libresolv.tbd`
# to the dependencies of the app target in src-tauri/gen/apple/project.yml,
# and makes the Xcode project again with xcodegen.
#
# Why: the crate netdev (iroh -> netwatch -> netdev) reads the DNS servers
# of iOS through libresolv (res_9_ninit, res_9_getservers, res_9_ndestroy).
# Xcode links the Rust static library libapp.a, and a static library does
# not carry the `#[link(name = "resolv")]` of a crate to the link of Xcode.
# Tauri 2.13 has no setting for a system library: bundle.iOS.frameworks
# takes only frameworks. With no libresolv, the link of each iOS build
# fails with "Undefined symbols ... _res_9_ninit".
#
# `tauri ios build` does not make the project again, so the change stays
# for the build. Run this script again after each `tauri ios init`.
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: ios-init.sh <path of the Tauri CLI>" >&2
  exit 2
fi
tauri=$1
mobile=$(cd "$(dirname "$0")/.." && pwd)
apple="$mobile/src-tauri/gen/apple"
spec="$apple/project.yml"

cd "$mobile"
"$tauri" ios init --ci

if [ ! -f "$spec" ]; then
  echo "ios-init: FAIL: $spec is not there after tauri ios init" >&2
  exit 1
fi

if ! grep -q -E '^ *- sdk: libresolv\.tbd$' "$spec"; then
  anchors=$(grep -c -E '^ *- sdk: WebKit\.framework$' "$spec" || true)
  if [ "$anchors" -ne 1 ]; then
    echo "ios-init: FAIL: $spec has $anchors lines '- sdk: WebKit.framework'. Expected one." >&2
    exit 1
  fi
  tmp=$(mktemp)
  awk '{ print } /^ *- sdk: WebKit\.framework$/ { sub(/-.*/, ""); print $0 "- sdk: libresolv.tbd" }' \
    "$spec" >"$tmp"
  mv "$tmp" "$spec"
fi

(cd "$apple" && xcodegen generate --spec project.yml)

if ! grep -q 'libresolv.tbd' "$apple"/*.xcodeproj/project.pbxproj; then
  echo "ios-init: FAIL: the Xcode project does not link libresolv.tbd" >&2
  exit 1
fi
echo "ios-init: the Xcode project links libresolv.tbd"
