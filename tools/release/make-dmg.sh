#!/bin/bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Puts Perpendiculars.app on a disk image to drag into Applications.
#
#   tools/release/make-dmg.sh Perpendiculars.app Perpendiculars-0.1.0.dmg
#
# With MACOS_SIGNING_IDENTITY set the image is signed too, and with
# NOTARY_API_KEY_P8_BASE64, NOTARY_API_KEY_ID and NOTARY_API_ISSUER (an App
# Store Connect API key) it is notarized and the ticket stapled, so it
# opens without warnings on any Mac. Sign the app first (sign-macos.sh).
set -euo pipefail

app=${1:?usage: make-dmg.sh Perpendiculars.app OUT.dmg}
dmg=${2:?usage: make-dmg.sh Perpendiculars.app OUT.dmg}
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

stage="$tmp/Perpendiculars"
mkdir "$stage"
ditto "$app" "$stage/Perpendiculars.app"
ln -s /Applications "$stage/Applications"
cp "$root/THIRD_PARTY_NOTICES.md" "$root/LICENSE" "$stage/"
# hdiutil now and then fails with "Resource busy" on a busy Mac (CI runners
# especially): try again, and say why each time.
for try in 1 2 3; do
  rm -f "$dmg"
  if hdiutil create -volname Perpendiculars -srcfolder "$stage" -fs HFS+ \
    -format UDZO -imagekey zlib-level=9 "$dmg" >"$tmp/hdiutil.log" 2>&1; then
    break
  fi
  echo "hdiutil create failed (try $try):" >&2
  cat "$tmp/hdiutil.log" >&2
  [ "$try" = 3 ] && exit 1
  sleep $((try * 5))
done

if [ -n "${MACOS_SIGNING_IDENTITY:-}" ]; then
  codesign --force --timestamp --sign "$MACOS_SIGNING_IDENTITY" "$dmg"
  if [ -n "${NOTARY_API_KEY_P8_BASE64:-}" ]; then
    echo "$NOTARY_API_KEY_P8_BASE64" | base64 --decode > "$tmp/key.p8"
    xcrun notarytool submit "$dmg" --key "$tmp/key.p8" \
      --key-id "${NOTARY_API_KEY_ID:?}" --issuer "${NOTARY_API_ISSUER:?}" --wait
    xcrun stapler staple "$dmg"
  fi
fi
hdiutil verify -quiet "$dmg"
echo "made $dmg ($(du -h "$dmg" | cut -f1))"
