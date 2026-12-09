#!/bin/bash
# Stage 0: list which virtio-win drivers ship ARM64 builds for Windows 11.
#
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Usage: ./audit-virtio-win.sh <virtio-win.iso>
# Get the ISO from the Fedora virtio-win project ("stable-virtio" download).
set -euo pipefail

iso="${1:-}"
[[ -f "$iso" ]] || { echo "usage: $0 <virtio-win.iso>" >&2; exit 1; }
[[ "$(uname -s)" == "Darwin" ]] || { echo "runs on macOS (uses hdiutil)" >&2; exit 1; }

mnt="$(mktemp -d)"
cleanup() { hdiutil detach "$mnt" -quiet 2>/dev/null || true; rmdir "$mnt" 2>/dev/null || true; }
trap cleanup EXIT
hdiutil attach -readonly -nobrowse -mountpoint "$mnt" "$iso" -quiet

echo "virtio-win: $(cat "$mnt"/data/info.json 2>/dev/null | grep -o '"version"[^,]*' | head -1 || basename "$iso")"
echo
printf '%-14s %-8s %s\n' "Driver" "Win11" "ARM64 .inf files"
printf '%-14s %-8s %s\n' "------" "-----" "----------------"
for drv_dir in "$mnt"/*/; do
    drv="$(basename "$drv_dir")"
    arm_dirs="$(find "$drv_dir" -type d -iname ARM64 2>/dev/null | sort)"
    [[ -n "$arm_dirs" ]] || { printf '%-14s %-8s %s\n' "$drv" "-" "no ARM64 build"; continue; }
    w11="no"; echo "$arm_dirs" | grep -qi '/w11/' && w11="yes"
    infs="$(echo "$arm_dirs" | while read -r d; do find "$d" -maxdepth 1 -iname '*.inf' -exec basename {} \; ; done | sort -u | tr '\n' ' ')"
    printf '%-14s %-8s %s\n' "$drv" "$w11" "${infs:-(no .inf)}"
done
