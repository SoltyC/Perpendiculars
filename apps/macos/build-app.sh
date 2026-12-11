#!/usr/bin/env bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Builds Perpendiculars.app: the Swift app with perpctl and perp-engine
# inside, and the Windows guest tools, Secure Boot firmware, QEMU, swtpm and
# Samba when given.
#
#   apps/macos/build-app.sh [--guest-tools DIR] [--firmware DIR] [--tools DIR]
#                           [--out DIR] [--skip-cargo]
#
# --firmware takes the output of tools/firmware/build-edk2.sh, --tools that
# of tools/bundle/bundle-macos-tools.py.
#
# QEMU and swtpm are not bundled yet: install them with Homebrew.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out="$root/build"
tools=""
firmware=""
bundled_tools=""
cargo_build=1
while [ $# -gt 0 ]; do
  case "$1" in
    --guest-tools) tools="$2"; shift 2 ;;
    --firmware) firmware="$2"; shift 2 ;;
    --tools) bundled_tools="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --skip-cargo) cargo_build=0; shift ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

if [ "$cargo_build" = 1 ]; then
  (cd "$root" && cargo build --release -p perpctl -p perp-sandbox -p perp-mcp)
fi
swift build -c release --package-path "$here"
bin="$(swift build -c release --package-path "$here" --show-bin-path)"

app="$out/Perpendiculars.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$here/Info.plist" "$app/Contents/Info.plist"
cp "$bin/Perpendiculars" "$app/Contents/MacOS/Perpendiculars"
cp "$root/target/release/perpctl" "$root/target/release/perp-engine" \
  "$root/target/release/perp-sandbox" "$root/target/release/perp-mcp" "$app/Contents/MacOS/"
if [ -n "$tools" ]; then
  mkdir -p "$app/Contents/Resources/GuestTools"
  cp "$tools/perp-service.exe" "$app/Contents/Resources/GuestTools/"
  if [ -f "$tools/perp-agent.exe" ]; then
    cp "$tools/perp-agent.exe" "$app/Contents/Resources/GuestTools/"
  fi
fi
if [ -n "$firmware" ]; then
  mkdir -p "$app/Contents/Resources/firmware"
  cp "$firmware/perp-aarch64-code.fd" "$firmware/perp-aarch64-vars-ms.fd" \
    "$firmware/EDK2-LICENSE.txt" "$app/Contents/Resources/firmware/"
  if [ -f "$firmware/EDK2-THIRD-PARTY.txt" ]; then
    cp "$firmware/EDK2-THIRD-PARTY.txt" "$app/Contents/Resources/firmware/"
  fi
fi
cp "$root/THIRD_PARTY_NOTICES.md" "$root/LICENSE" "$app/Contents/Resources/"
if [ -n "$bundled_tools" ]; then
  # ditto keeps the signatures and QEMU's entitlements.
  ditto "$bundled_tools" "$app/Contents/Resources/qemu"
fi

# Ad-hoc signature: enough to run on this Mac. Releases are signed with a
# Developer ID and notarized (Stage 7).
codesign --force --deep --preserve-metadata=entitlements --sign - "$app"
echo "Built $app"
