#!/usr/bin/env bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Builds the QEMU that Perpendiculars ships: the release pinned in
# tools/bundle/qemu.pin (checked against its SHA-256), with our patches
# (tools/bundle/patches/qemu/*.patch, in name order), and only what the
# engine uses: the aarch64 machine with HVF (TCG for tests), VNC, the Cocoa
# window, Core Audio, user networking (libslirp), USB passthrough (libusb),
# the TPM and pflash. No qemu-img and no other tools.
#
#   tools/bundle/build-qemu.sh [PREFIX]
#
# Installs into PREFIX (default: build/qemu-prefix):
#   bin/qemu-system-aarch64   share/qemu/   licenses/   PERP-BUILD.txt
# tools/bundle/bundle-macos-tools.py --qemu PREFIX takes it from there.
#
# macOS: brew install ninja pkgconf glib pixman libslirp libusb
# Linux (to try the build; KVM instead of HVF): apt-get install ninja-build
#   pkg-config libglib2.0-dev libpixman-1-dev libslirp-dev libusb-1.0-0-dev
#   python3-venv flex bison
# The source archive is kept in $PERP_SOURCE_CACHE (default build/sources).
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
prefix="$(mkdir -p "${1:-$root/build/qemu-prefix}" && cd "${1:-$root/build/qemu-prefix}" && pwd)"
cache="$(mkdir -p "${PERP_SOURCE_CACHE:-$root/build/sources}" && cd "${PERP_SOURCE_CACHE:-$root/build/sources}" && pwd)"
work="${QEMU_WORK:-$root/build/qemu-work}"
jobs="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)"

# shellcheck source=qemu.pin
. "$here/qemu.pin"
archive="$cache/$(basename "$QEMU_URL")"

sha256() {
    if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1
    else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

if [ ! -f "$archive" ] || [ "$(sha256 "$archive")" != "$QEMU_SHA256" ]; then
    echo "downloading $QEMU_URL"
    curl --fail --location --retry 5 --silent --show-error -o "$archive.part" "$QEMU_URL"
    mv "$archive.part" "$archive"
fi
got="$(sha256 "$archive")"
if [ "$got" != "$QEMU_SHA256" ]; then
    echo "$archive: SHA-256 is $got, qemu.pin says $QEMU_SHA256" >&2
    exit 1
fi

rm -rf "$work"
mkdir -p "$work"
tar -xf "$archive" -C "$work"
src="$work/qemu-$QEMU_VERSION"
patches=()
for p in "$here"/patches/qemu/*.patch; do
    [ -e "$p" ] || continue
    echo "applying $(basename "$p")"
    patch -d "$src" -p1 --forward --batch <"$p"
    patches+=("$(basename "$p")")
done

# `qemu-system-aarch64 --version` names the patches, without number and
# extension ("QEMU emulator version 11.1.3 (perpendiculars: coreaudio-input
# slirp-host-loopback slirp-guestfwd-unix)"): the engine gives Windows a
# microphone on the Mac, keeps it off the Mac's localhost, and serves
# shared folders without QEMU starting Samba, only when they are named.
features=()
for p in ${patches[@]+"${patches[@]}"}; do
    f="${p%.patch}"
    features+=("${f#[0-9][0-9][0-9][0-9]-}")
done
pkgversion="perpendiculars${features[*]+: ${features[*]}}"

case "$(uname -s)" in
    Darwin) platform=(--enable-hvf --enable-cocoa --enable-coreaudio) ;;
    Linux) platform=(--enable-kvm --disable-gtk --disable-sdl) ;;
    *) echo "unsupported: $(uname -s)" >&2; exit 1 ;;
esac

# --without-default-features turns off everything optional; then only what
# the engine uses goes back on.
mkdir -p "$src/build"
(cd "$src/build" && ../configure \
    --prefix="$prefix" \
    --target-list=aarch64-softmmu \
    --without-default-features \
    --disable-docs \
    --disable-tools \
    --disable-guest-agent \
    --disable-werror \
    --with-pkgversion="$pkgversion" \
    --enable-tcg \
    --enable-fdt=internal \
    --enable-slirp \
    --enable-vnc \
    --enable-pixman \
    --enable-libusb \
    --enable-tpm \
    --enable-install-blobs \
    "${platform[@]}")
ninja -C "$src/build" -j "$jobs"
ninja -C "$src/build" install

# The licences, for the app's notices and the bundle.
rm -rf "$prefix/licenses"
mkdir -p "$prefix/licenses"
for f in COPYING COPYING.LIB LICENSE; do
    cp "$src/$f" "$prefix/licenses/"
done

{
    echo "QEMU $QEMU_VERSION"
    echo "source: $QEMU_URL"
    echo "sha256: $QEMU_SHA256"
    echo "patches: ${patches[*]:-none}"
    echo "built on: $(uname -sm)"
} >"$prefix/PERP-BUILD.txt"
"$prefix/bin/qemu-system-aarch64" --version | head -1
echo "installed in $prefix"
