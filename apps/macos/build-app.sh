#!/usr/bin/env bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Builds Perpendiculars.app: the Swift app with perpctl and perp-engine
# inside, and the Windows guest tools and Secure Boot firmware when given.
#
#   apps/macos/build-app.sh [--guest-tools DIR] [--firmware DIR] [--out DIR] [--skip-cargo]
#
# --firmware takes the output of tools/firmware/build-edk2.sh.
#
# QEMU and swtpm are not bundled yet: install them with Homebrew.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out="$root/build"
tools=""
firmware=""
cargo_build=1
while [ $# -gt 0 ]; do
  case "$1" in
    --guest-tools) tools="$2"; shift 2 ;;
    --firmware) firmware="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --skip-cargo) cargo_build=0; shift ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

if [ "$cargo_build" = 1 ]; then
  (cd "$root" && cargo build --release -p perpctl)
fi
swift build -c release --package-path "$here"
bin="$(swift build -c release --package-path "$here" --show-bin-path)"

app="$out/Perpendiculars.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$here/Info.plist" "$app/Contents/Info.plist"
cp "$bin/Perpendiculars" "$app/Contents/MacOS/Perpendiculars"
cp "$root/target/release/perpctl" "$root/target/release/perp-engine" "$app/Contents/MacOS/"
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
fi

# Ad-hoc signature: enough to run on this Mac. Releases are signed with a
# Developer ID and notarized (Stage 7).
codesign --force --deep --sign - "$app"
echo "Built $app"
