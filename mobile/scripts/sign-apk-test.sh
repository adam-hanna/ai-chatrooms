#!/usr/bin/env bash
# The test of sign-apk.sh (issue #531, acceptance): with a new test key, the
# script signs and passes; with the certificate of another key, it fails and
# leaves no signed file. mobile.yml runs it on the unsigned release .apk.
#
#   sign-apk-test.sh <unsigned.apk>
#
# The two test keys and their random passwords exist only in a temporary
# folder, which the script deletes at its end, also after a failure. The
# script prints no password. It needs keytool (a JDK) and the Android
# build-tools of sign-apk.sh.
set -euo pipefail
trap 'echo "sign-apk-test: line $LINENO exited $?: $BASH_COMMAND" >&2' ERR

apk=${1:?usage: sign-apk-test.sh <unsigned.apk>}
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
cleanup() {
  rm -rf "$work"
}
trap cleanup EXIT

# A new key store with one key, and the SHA-256 of its certificate in
# "$work/$1.sha256". The password is random and is only in the environment of
# keytool. PKCS12 has one password for the store and the key.
make_key() {
  local name=$1 TEST_PASSWORD
  TEST_PASSWORD=$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')
  export TEST_PASSWORD
  printf '%s' "$TEST_PASSWORD" > "$work/$name.password"
  keytool -genkeypair -keystore "$work/$name.p12" -storetype PKCS12 \
    -storepass:env TEST_PASSWORD -alias test -keyalg RSA -keysize 2048 \
    -validity 2 -dname "CN=Test key $name, O=Not a release key" > /dev/null 2>&1
  keytool -list -v -keystore "$work/$name.p12" -storetype PKCS12 \
    -storepass:env TEST_PASSWORD -alias test |
    sed -n 's/^[[:space:]]*SHA256: \([0-9A-F:]*\)$/\1/p' > "$work/$name.sha256"
  if ! [ -s "$work/$name.sha256" ]; then
    echo "sign-apk-test: keytool gave no SHA-256 for the test key $name" >&2
    exit 1
  fi
}

# Runs sign-apk.sh with the key $1 and the expected certificate of the key $2.
sign_with() {
  local key=$1 certificate=$2 out=$3
  ANDROID_KEYSTORE_FILE="$work/$key.p12" \
    ANDROID_KEYSTORE_PASSWORD="$(cat "$work/$key.password")" \
    ANDROID_KEY_ALIAS=test \
    ANDROID_KEY_PASSWORD="$(cat "$work/$key.password")" \
    "$here/sign-apk.sh" "$apk" "$out" "$(cat "$work/$certificate.sha256")"
}

make_key first
make_key second

echo "sign-apk-test: case 1, the key and its own certificate"
sign_with first first "$work/good.apk"
if [ ! -s "$work/good.apk" ]; then
  echo "sign-apk-test: FAIL: sign-apk.sh passed but made no signed file" >&2
  exit 1
fi

echo "sign-apk-test: case 2, the key and the certificate of another key"
if sign_with first second "$work/wrong.apk" 2> "$work/wrong.err"; then
  echo "sign-apk-test: FAIL: sign-apk.sh passed for a wrong certificate" >&2
  exit 1
fi
cat "$work/wrong.err" >&2
# The failure must be the certificate check, not an earlier error.
if ! grep -qF "is signed with another certificate" "$work/wrong.err"; then
  echo "sign-apk-test: FAIL: sign-apk.sh failed for another reason than the certificate" >&2
  exit 1
fi
if [ -e "$work/wrong.apk" ]; then
  echo "sign-apk-test: FAIL: sign-apk.sh left a signed file for a wrong certificate" >&2
  exit 1
fi

echo "sign-apk-test: both cases passed"
