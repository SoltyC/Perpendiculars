#!/usr/bin/env bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Finds which EDK2 change stopped booting under Hypervisor.framework.
# Boots each firmware in DIR with the display test (it starts the UEFI
# shell from a disk and types into it, so it needs the timer interrupt that
# our 202608 build never gets under HVF) and prints which ones boot.
#
#   tools/firmware/bisect-hvf.sh [--search] DIR
#
# DIR is the "firmware-bisect" download of the Firmware bisect workflow
# (Actions > Firmware bisect): one folder per build, in history order by
# name (e.g. firmware-000-edk2-stable202411/, firmware-029-ae8ab71.../).
# Without --search every build is booted. With --search the first must
# boot and the last hang, and a binary search boots only about log2(N)
# builds to find the first that hangs. Run on an Apple silicon Mac from a checkout,
# with Rust, QEMU and swtpm (Homebrew's, or PERP_QEMU and PERP_SWTPM set to
# the bundled ones). A release that hangs fails after about 3 minutes; the
# whole run takes up to half an hour. Each release's output is kept in
# build/bisect-hvf/<release>.log.
set -euo pipefail

search=0
if [ "${1:-}" = "--search" ]; then
  search=1
  shift
fi
dir="${1:?usage: $0 [--search] DIR (the firmware-bisect download)}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
logs="$root/build/bisect-hvf"
mkdir -p "$logs"
cd "$root"

if [ "$(uname -sm)" != "Darwin arm64" ]; then
  echo "This needs an Apple silicon Mac (Hypervisor.framework)." >&2
  exit 1
fi

builds=()
for fw in "$dir"/*/; do
  fw="${fw%/}"
  [ -f "$fw/perp-aarch64-code.fd" ] && builds+=("$fw")
done
if [ "${#builds[@]}" -eq 0 ]; then
  echo "No firmware folders in $dir (each needs perp-aarch64-code.fd)." >&2
  exit 1
fi

echo "Building the test once..."
cargo test -q -p perp-qemu --test display --no-run

results=()
# Boots one build; prints and records the result; returns 0 if it boots,
# 1 if it hangs, 2 if it fails another way.
try_one() {
  local fw="$1" name log start result rc
  name="$(basename "$fw")"
  name="${name#firmware-}"
  log="$logs/$name.log"
  printf '%-52s ' "$name"
  start=$SECONDS
  if PERP_RUN_HVF_TESTS=1 PERP_TEST_FIRMWARE_DIR="$fw" \
    cargo test -p perp-qemu --test display -- --nocapture >"$log" 2>&1; then
    if grep -q -E "skipping|not typing" "$log"; then
      echo "the test skipped instead of booting:" >&2
      grep -E "skipping|not typing" "$log" >&2
      exit 1
    fi
    result="boots"
    rc=0
  elif grep -q "no shell prompt" "$log"; then
    result="HANGS (no shell prompt)"
    rc=1
  else
    result="fails another way (see $log)"
    rc=2
  fi
  echo "$result ($((SECONDS - start)) s)"
  results+=("$name: $result")
  return $rc
}

if [ "$search" -eq 0 ]; then
  for fw in "${builds[@]}"; do
    try_one "$fw" || true
  done
else
  # Invariant: builds[good] boots, builds[bad] hangs.
  good=0
  bad=$((${#builds[@]} - 1))
  rc=0
  try_one "${builds[$good]}" || rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "The first build must boot for --search; run without it." >&2
    exit 1
  fi
  rc=0
  try_one "${builds[$bad]}" || rc=$?
  if [ "$rc" -ne 1 ]; then
    echo "The last build must hang for --search; run without it." >&2
    exit 1
  fi
  while [ $((bad - good)) -gt 1 ]; do
    mid=$(((good + bad) / 2))
    rc=0
    try_one "${builds[$mid]}" || rc=$?
    case "$rc" in
      0) good=$mid ;;
      1) bad=$mid ;;
      *)
        # Can't tell: try its neighbours instead of guessing.
        echo "  ...skipping it; the search goes on without it" >&2
        unset 'builds[mid]'
        builds=("${builds[@]}")
        bad=$((bad - 1))
        ;;
    esac
  done
  echo
  echo "Last that boots:  $(basename "${builds[$good]}")"
  echo "First that hangs: $(basename "${builds[$bad]}")"
fi

echo
echo "Summary (also in $logs/summary.txt):"
printf '%s\n' "${results[@]}" | tee "$logs/summary.txt"
echo
echo "The first build that hangs after one that boots holds the change."
