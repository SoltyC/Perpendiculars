#!/bin/bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Signs Perpendiculars.app, inside out.
#
#   tools/release/sign-macos.sh Perpendiculars.app
#
# With MACOS_SIGNING_IDENTITY set ("Developer ID Application: ... (TEAM)")
# it signs for distribution: hardened runtime, secure timestamps, each
# program with its own entitlements (QEMU keeps
# com.apple.security.hypervisor, and the app and QEMU may use the microphone,
# com.apple.security.device.audio-input). The identity must be in a keychain; in CI,
# MACOS_SIGNING_CERT_P12_BASE64 and MACOS_SIGNING_CERT_PASSWORD import it
# into a temporary one first.
#
# Without it, it signs ad hoc, as for the developer preview: the app runs
# on the Mac that built it, and elsewhere after
# `xattr -dr com.apple.quarantine`.
set -euo pipefail

app=${1:?usage: sign-macos.sh Perpendiculars.app}
[ -d "$app/Contents/MacOS" ] || { echo "not an app: $app" >&2; exit 1; }
identity=${MACOS_SIGNING_IDENTITY:-}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

if [ -z "$identity" ]; then
  codesign --force --deep --preserve-metadata=entitlements --sign - "$app"
else
  if [ -n "${MACOS_SIGNING_CERT_P12_BASE64:-}" ]; then
    keychain="$tmp/signing.keychain-db"
    pass=$(uuidgen)
    security create-keychain -p "$pass" "$keychain"
    security set-keychain-settings -lut 3600 "$keychain"
    security unlock-keychain -p "$pass" "$keychain"
    echo "$MACOS_SIGNING_CERT_P12_BASE64" | base64 --decode > "$tmp/cert.p12"
    security import "$tmp/cert.p12" -k "$keychain" -P "${MACOS_SIGNING_CERT_PASSWORD:-}" \
      -T /usr/bin/codesign
    security set-key-partition-list -S apple-tool:,apple: -s -k "$pass" "$keychain" >/dev/null
    security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')
  fi
  sign() {
    codesign --force --timestamp --options runtime --sign "$identity" "$@"
  }
  is_macho() {
    case "$(head -c 4 "$1" | xxd -p)" in
      cffaedfe|cafebabe|cefaedfe) return 0 ;;
      *) return 1 ;;
    esac
  }
  # Libraries first, then the programs that load them, then the app.
  if [ -d "$app/Contents/Resources/qemu/lib" ]; then
    find "$app/Contents/Resources/qemu/lib" -type f | while read -r f; do
      if is_macho "$f"; then sign "$f"; fi
    done
  fi
  for f in "$app/Contents/Resources/qemu/bin"/* "$app/Contents/MacOS"/*; do
    [ -f "$f" ] && is_macho "$f" || continue
    [ "$(basename "$f")" = Perpendiculars ] && continue
    ents="$tmp/$(basename "$f").plist"
    if codesign -d --entitlements - --xml "$f" > "$ents" 2>/dev/null && [ -s "$ents" ]; then
      sign --entitlements "$ents" "$f"
    else
      sign "$f"
    fi
  done
  # The app is who macOS asks about the microphone (QEMU records for it).
  cat > "$tmp/app.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>com.apple.security.device.audio-input</key>
	<true/>
</dict>
</plist>
PLIST
  sign --entitlements "$tmp/app.plist" "$app"
fi

codesign --verify --deep --strict "$app"
# QEMU keeps the right to use Hypervisor.framework.
qemu="$app/Contents/Resources/qemu/bin/qemu-system-aarch64"
if [ -f "$qemu" ]; then
  codesign -d --entitlements - --xml "$qemu" | grep -q com.apple.security.hypervisor
fi
echo "signed $app (${identity:-ad hoc})"
