#!/usr/bin/env bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Builds Perpendiculars' UEFI firmware: EDK2's ArmVirtQemu with Secure Boot
# and the TPM 2.0 drivers, and a variable store with Microsoft's Secure Boot
# keys enrolled, so Windows 11 boots with Secure Boot on from the first
# start. QEMU's own aarch64 firmware (the one Homebrew ships) is built
# without Secure Boot.
#
#   tools/firmware/build-edk2.sh [OUT_DIR]
#
# Writes to OUT_DIR (default: build/firmware):
#   perp-aarch64-code.fd     firmware, read-only (pflash unit 0), 64 MiB
#   perp-aarch64-vars.fd     empty variable store: Secure Boot off
#   perp-aarch64-vars-ms.fd  Microsoft keys enrolled: Secure Boot on
#   Shell.efi                an unsigned UEFI program, only for tests
#   EDK2-LICENSE.txt         EDK2's licence (BSD-2-Clause-Patent)
#   EDK2-THIRD-PARTY.txt     licences of the code EDK2 brings in (OpenSSL,
#                            Brotli, libfdt, ...)
#   VERSION                  the EDK2 release and build options
#
# Runs on Linux (x86-64 or arm64) or macOS with an aarch64 cross compiler.
# On Ubuntu:
#   sudo apt-get install gcc-aarch64-linux-gnu acpica-tools uuid-dev \
#     build-essential python3 python3-venv git
# The keys are enrolled with virt-fw-vars (pip package virt-firmware).
set -euo pipefail

# edk2-stable202611 maps only the UART and fw_cfg in its early page tables,
# so probing the TPM on QEMU's platform bus faults (Synchronous Exception in
# Tcg2ConfigPei). 202608 maps all of the virt machine's devices.
# EDK2_TAG may also be a full 40-character commit id.
EDK2_TAG="${EDK2_TAG:-edk2-stable202608}"
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out="$(mkdir -p "${1:-$root/build/firmware}" && cd "${1:-$root/build/firmware}" && pwd)"
work="${EDK2_WORK:-$root/build/edk2-work}"
jobs="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)"

mkdir -p "$work"
if [ ! -d "$work/edk2/.git" ]; then
  if [[ "$EDK2_TAG" =~ ^[0-9a-f]{40}$ ]]; then
    # A commit between releases (the firmware bisect): GitHub serves any
    # commit by its full id.
    git init --quiet "$work/edk2"
    git -C "$work/edk2" fetch --quiet --depth 1 https://github.com/tianocore/edk2.git "$EDK2_TAG"
    git -C "$work/edk2" checkout --quiet FETCH_HEAD
  else
    git clone --quiet --depth 1 --branch "$EDK2_TAG" https://github.com/tianocore/edk2.git "$work/edk2"
  fi
  # Not the unit-test frameworks: the firmware doesn't use them, and older
  # releases point at one (subhook) whose repository is gone.
  git -C "$work/edk2" config --file .gitmodules --get-regexp '\.path$' |
    awk '{ print $2 }' | grep -v '^UnitTestFrameworkPkg/' |
    xargs git -C "$work/edk2" submodule update --quiet --init --depth 1 --recommend-shallow --
fi

# A cross compiler unless this machine is arm64 already.
case "$(uname -m)" in
  aarch64 | arm64) export GCC_AARCH64_PREFIX="${GCC_AARCH64_PREFIX:-}" ;;
  *) export GCC_AARCH64_PREFIX="${GCC_AARCH64_PREFIX:-aarch64-linux-gnu-}" ;;
esac

# Secure Boot and TPM 2.0 for Windows 11. No built-in UEFI shell: with
# Secure Boot on, it would run without a signature. Errors only on the
# console.
options=(
  -D SECURE_BOOT_ENABLE=TRUE
  -D TPM2_ENABLE=TRUE
  -D TPM2_CONFIG_ENABLE=TRUE
  -D BUILD_SHELL=FALSE
  -D DEBUG_PRINT_ERROR_LEVEL=0x80000000
)

(
  cd "$work/edk2"
  make -s -C BaseTools -j "$jobs" >/dev/null 2>&1 || make -C BaseTools -j "$jobs"
  # edksetup.sh reads unset variables, and this script's arguments.
  set +u --
  # shellcheck disable=SC1091
  source ./edksetup.sh >/dev/null
  set -u
  build -q -a AARCH64 -t GCC -b RELEASE -n "$jobs" \
    -p ArmVirtPkg/ArmVirtQemu.dsc "${options[@]}"
  # An unsigned program for the Secure Boot test.
  build -q -a AARCH64 -t GCC -b RELEASE -n "$jobs" \
    -p ShellPkg/ShellPkg.dsc -m ShellPkg/Application/Shell/Shell.inf
)

# Build/ArmVirtQemu-AArch64 in newer releases, -AARCH64 in older ones.
fv="$(ls -d "$work/edk2/Build"/ArmVirtQemu-*/RELEASE_GCC/FV | head -n 1)"
shell_efi="$work/edk2/Build/Shell/RELEASE_GCC/AARCH64/Shell_7C04A583-9E3E-4f1c-AD65-E05268D0B4D1.efi"

# QEMU's virt machine wants both flash devices to be exactly 64 MiB.
cp "$fv/QEMU_EFI.fd" "$out/perp-aarch64-code.fd"
cp "$fv/QEMU_VARS.fd" "$out/perp-aarch64-vars.fd"
truncate -s 64M "$out/perp-aarch64-code.fd" "$out/perp-aarch64-vars.fd"
cp "$shell_efi" "$out/Shell.efi"
# EDK2 is BSD-2-Clause-Patent; its licence travels with the binaries.
cp "$work/edk2/License.txt" "$out/EDK2-LICENSE.txt"
# So do the licences of its submodules (not the test frameworks or the
# build tools, which are not in the firmware).
{
  echo "Code from these projects is part of EDK2 and may be in the firmware."
  git -C "$work/edk2" submodule foreach --quiet 'echo "$sm_path"' |
    grep -v -e '^UnitTestFrameworkPkg/' -e '^BaseTools/' |
    while read -r sm; do
      echo
      echo "==== $sm"
      found=
      for f in "$work/edk2/$sm"/LICENSE* "$work/edk2/$sm"/COPYING* "$work/edk2/$sm"/NOTICE*; do
        [ -f "$f" ] || continue
        echo "---- $(basename "$f")"
        cat "$f"
        found=1
      done
      [ -n "$found" ] || echo "(no licence file; see the licence headers in its sources, e.g. libfdt is BSD-2-Clause OR GPL-2.0-or-later)"
    done
} > "$out/EDK2-THIRD-PARTY.txt"

# Microsoft's OEM platform key (so Microsoft can sign KEK updates), both
# Microsoft KEKs, and every Microsoft db certificate: Windows (2011 and
# 2023), third-party UEFI (2011 and 2023) and option ROMs.
if ! command -v virt-fw-vars >/dev/null; then
  python3 -m venv "$work/venv"
  "$work/venv/bin/pip" install --quiet virt-firmware
  PATH="$work/venv/bin:$PATH"
fi
virt-fw-vars --input "$out/perp-aarch64-vars.fd" --output "$out/perp-aarch64-vars-ms.fd" \
  --enroll-microsoft --microsoft-kek all --microsoft-db all --secure-boot >/dev/null 2>&1

{
  echo "edk2 $EDK2_TAG ($(git -C "$work/edk2" rev-parse HEAD))"
  echo "ArmVirtPkg/ArmVirtQemu.dsc RELEASE ${options[*]}"
  echo "keys: virt-fw-vars $(virt-fw-vars --version 2>/dev/null || pip show virt-firmware 2>/dev/null | awk '/^Version/ {print $2}') --enroll-microsoft --microsoft-kek all --microsoft-db all"
} >"$out/VERSION"
echo "Firmware in $out:"
ls -l "$out"
