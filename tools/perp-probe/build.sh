#!/bin/bash
# Build perp-probe and sign it (ad hoc) with the hypervisor entitlement.
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail
cd "$(dirname "$0")"

if [[ "$(uname -s)" != "Darwin" || "$(uname -m)" != "arm64" ]]; then
    echo "perp-probe runs on Apple silicon Macs only." >&2
    exit 1
fi
if ! xcrun --find clang >/dev/null 2>&1; then
    echo "Install the Xcode command-line tools first: xcode-select --install" >&2
    exit 1
fi

mkdir -p build
xcrun clang -O2 -Wall -Wextra -o build/perp-probe perp_probe.c -framework Hypervisor
codesign --force --sign - --entitlements entitlements.plist build/perp-probe
echo "Built build/perp-probe"
