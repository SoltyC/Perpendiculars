#!/usr/bin/env bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Finds which EDK2 release stopped booting under Hypervisor.framework.
# Boots each firmware in DIR with the display test (it starts the UEFI
# shell from a disk and types into it, so it needs the timer interrupt that
# our 202608 build never gets under HVF) and prints which releases boot.
#
#   tools/firmware/bisect-hvf.sh DIR
#
# DIR is the "firmware-bisect" download of the Firmware bisect workflow
# (Actions > Firmware bisect): one folder per release, e.g.
# firmware-edk2-stable202408/. Run on an Apple silicon Mac from a checkout,
# with Rust, QEMU and swtpm (Homebrew's, or PERP_QEMU and PERP_SWTPM set to
# the bundled ones). A release that hangs fails after about 3 minutes; the
# whole run takes up to half an hour. Each release's output is kept in
# build/bisect-hvf/<release>.log.
set -euo pipefail

dir="${1:?usage: $0 DIR (the firmware-bisect download)}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
logs="$root/build/bisect-hvf"
mkdir -p "$logs"
cd "$root"

if [ "$(uname -sm)" != "Darwin arm64" ]; then
  echo "This needs an Apple silicon Mac (Hypervisor.framework)." >&2
  exit 1
fi

echo "Building the test once..."
cargo test -q -p perp-qemu --test display --no-run

found=0
results=()
for fw in "$dir"/*/; do
  fw="${fw%/}"
  [ -f "$fw/perp-aarch64-code.fd" ] || continue
  found=$((found + 1))
  name="$(basename "$fw")"
  name="${name#firmware-}"
  log="$logs/$name.log"
  printf '%-22s ' "$name"
  start=$SECONDS
  if PERP_RUN_HVF_TESTS=1 PERP_TEST_FIRMWARE_DIR="$fw" \
    cargo test -p perp-qemu --test display -- --nocapture >"$log" 2>&1; then
    if grep -q -E "skipping|not typing" "$log"; then
      echo "the test skipped instead of booting:" >&2
      grep -E "skipping|not typing" "$log" >&2
      exit 1
    fi
    result="boots"
  elif grep -q "no shell prompt" "$log"; then
    result="HANGS (no shell prompt)"
  else
    result="fails another way (see $log)"
  fi
  echo "$result ($((SECONDS - start)) s)"
  results+=("$name: $result")
done

if [ "$found" -eq 0 ]; then
  echo "No firmware folders in $dir (each needs perp-aarch64-code.fd)." >&2
  exit 1
fi

echo
echo "Summary (also in $logs/summary.txt):"
printf '%s\n' "${results[@]}" | tee "$logs/summary.txt"
echo
echo "The first release that hangs after one that boots holds the change."
