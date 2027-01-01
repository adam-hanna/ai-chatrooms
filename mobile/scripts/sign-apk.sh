#!/usr/bin/env bash
# Sign the release .apk of the phone app (docs/design-phone.md, section 20.2):
# align it, sign it with the release key, and check that the signed file has
# exactly one signer certificate, with the SHA-256 that the caller expects.
# The job `sign_apk` of release.yml runs it; a person can run it too.
#
#   sign-apk.sh <unsigned.apk> <signed.apk> <certificate SHA-256>
#
# <certificate SHA-256> is 64 hex characters, with or without colons (keytool
# prints the form AA:BB:...). The release reads it from
# mobile/scripts/android-cert.sha256. The key comes from the environment only,
# and the script never prints it:
#   ANDROID_KEYSTORE_FILE      the path of the key store (.jks or PKCS12)
#   ANDROID_KEYSTORE_PASSWORD  the password of the key store
#   ANDROID_KEY_ALIAS          the alias of the key in it
#   ANDROID_KEY_PASSWORD       the password of the key (often the same)
# apksigner reads the two passwords with `env:`, so no password is on a
# command line.
#
# When the certificate differs, the script deletes the signed file and fails.
# A wrong key thus never gives a release file: Android refuses an update that
# another key signed, so each user would have to remove the app and pair
# again.
#
# Owner step P0 (docs/design-phone-issues.md): make the release key on your
# own machine, keep two backups in different places, and never commit it:
#
#   keytool -genkeypair -v -keystore aichatrooms-release.jks -storetype PKCS12 \
#     -alias aichatrooms -keyalg RSA -keysize 4096 -validity 10000 \
#     -dname "CN=AI Chatrooms"
#   keytool -list -v -keystore aichatrooms-release.jks -alias aichatrooms
#
# The second command prints the line "SHA256: ..." of the certificate: commit
# that value (only the value) as mobile/scripts/android-cert.sha256. Then put
# these secrets into the environment `release-signing`:
#   ANDROID_KEYSTORE           the key store file in base64 (`base64 -i <file>`)
#   ANDROID_KEYSTORE_PASSWORD, ANDROID_KEY_ALIAS, ANDROID_KEY_PASSWORD
#
# mobile/scripts/sign-apk-test.sh tests this script with two keys that it
# makes in a temporary folder.
set -euo pipefail
# Under `set -e` a failed command ends the script with no text. The trap names
# the line and the command, never a password: apksigner reads the passwords
# from the environment.
trap 'echo "sign-apk: line $LINENO exited $?: $BASH_COMMAND" >&2' ERR

usage="usage: sign-apk.sh <unsigned.apk> <signed.apk> <certificate SHA-256>"
in=${1:?$usage}
out=${2:?$usage}
expected=${3:?$usage}
for name in ANDROID_KEYSTORE_FILE ANDROID_KEYSTORE_PASSWORD ANDROID_KEY_ALIAS ANDROID_KEY_PASSWORD; do
  if [ -z "${!name:-}" ]; then
    echo "sign-apk: $name is not set" >&2
    exit 1
  fi
done
expected=$(printf '%s' "$expected" | tr -d ':[:space:]' | tr 'A-F' 'a-f')
if ! [[ "$expected" =~ ^[0-9a-f]{64}$ ]]; then
  echo "sign-apk: the expected certificate SHA-256 is not 64 hex characters" >&2
  exit 1
fi
if [ ! -f "$in" ]; then
  echo "sign-apk: no file $in" >&2
  exit 1
fi

sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
# The newest build-tools with both tools, by version order. A glob and a test
# for each entry, not `ls | sort`: under `pipefail` one entry that `ls` cannot
# read would end the script with no text (vibe-code, rc.1).
tools=""
for folder in "$sdk"/build-tools/*/; do
  [ -x "${folder}zipalign" ] && [ -x "${folder}apksigner" ] || continue
  if [ -z "$tools" ] || [ "$(printf '%s\n%s\n' "$tools" "$folder" | sort -V | tail -n 1)" = "$folder" ]; then
    tools="$folder"
  fi
done
if [ -z "$tools" ]; then
  echo "sign-apk: no build-tools with zipalign and apksigner in $sdk" >&2
  exit 1
fi
echo "sign-apk: build-tools ${tools%/}"

work=$(mktemp -d)
cleanup() {
  rm -rf "$work"
}
trap cleanup EXIT
rm -f "$out"

"${tools}zipalign" -p -f 4 "$in" "$work/aligned.apk"
"${tools}apksigner" sign \
  --ks "$ANDROID_KEYSTORE_FILE" --ks-pass env:ANDROID_KEYSTORE_PASSWORD \
  --ks-key-alias "$ANDROID_KEY_ALIAS" --key-pass env:ANDROID_KEY_PASSWORD \
  --out "$work/signed.apk" "$work/aligned.apk"
"${tools}apksigner" verify --print-certs "$work/signed.apk" > "$work/report.txt"
# The whole report for the log: it holds the certificates, which are public.
cat "$work/report.txt"
# Each signer scheme prints its certificate digest. The form of the line
# changed between build-tools versions ("Signer #1 certificate SHA-256
# digest:" and "V3.0 Signer: certificate SHA-256 digest:"), so the pattern
# takes only the part that each form has.
digests=$(sed -n 's/.*certificate SHA-256 digest: \([0-9a-fA-F]\{64\}\).*/\1/p' "$work/report.txt" |
  tr 'A-F' 'a-f' | sort -u)
if [ -z "$digests" ]; then
  echo "sign-apk: the report of apksigner has no certificate SHA-256" >&2
  exit 1
fi
if [ "$digests" != "$expected" ]; then
  echo "sign-apk: the .apk is signed with another certificate than $expected:" >&2
  printf '  %s\n' $digests >&2
  exit 1
fi
mv "$work/signed.apk" "$out"
echo "sign-apk: $out is signed with the certificate $expected"
