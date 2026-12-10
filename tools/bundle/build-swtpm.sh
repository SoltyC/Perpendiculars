#!/usr/bin/env bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Builds the swtpm that Perpendiculars ships, and the libtpms it is made
# of: the releases pinned in tools/bundle/swtpm.pin (fetched with git at the
# tag, which must be the pinned commit), with our patches
# (tools/bundle/patches/{libtpms,swtpm}/*.patch, in name order). Only the
# `swtpm` program the engine runs: no swtpm_setup certificates (gnutls), no
# CUSE, no tests.
#
#   tools/bundle/build-swtpm.sh [PREFIX]
#
# Installs into PREFIX (default: build/swtpm-prefix):
#   bin/swtpm   lib/libtpms*   licenses/{libtpms,swtpm}/   PERP-BUILD.txt
#   sources/    the source archives (git archive of the pinned commits)
# tools/bundle/bundle-macos-tools.py --swtpm PREFIX takes it from there.
#
# macOS: brew install autoconf automake libtool pkgconf openssl@3 glib
#   json-glib libtasn1
# Linux (to try the build): apt-get install autoconf automake libtool
#   pkg-config libssl-dev libglib2.0-dev libjson-glib-dev libtasn1-6-dev
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
prefix="$(mkdir -p "${1:-$root/build/swtpm-prefix}" && cd "${1:-$root/build/swtpm-prefix}" && pwd)"
work="${SWTPM_WORK:-$root/build/swtpm-work}"
jobs="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)"

# shellcheck source=swtpm.pin
. "$here/swtpm.pin"

# checkout NAME GIT TAG COMMIT VERSION: the source in $work/NAME, at the
# pinned commit, with our patches; its archive in PREFIX/sources.
checkout() {
    local name="$1" git="$2" tag="$3" commit="$4" version="$5"
    local dir="$work/$name"
    git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$tag" "$git" "$dir"
    local got
    got="$(git -C "$dir" rev-parse HEAD)"
    if [ "$got" != "$commit" ]; then
        echo "$name: tag $tag is commit $got, swtpm.pin says $commit" >&2
        exit 1
    fi
    git -C "$dir" archive --format=tar.gz --prefix="$name-$version/" \
        -o "$prefix/sources/$name-$version.tar.gz" "$commit"
    for p in "$here/patches/$name"/*.patch; do
        [ -e "$p" ] || continue
        echo "applying $name/$(basename "$p")"
        patch -d "$dir" -p1 --forward --batch <"$p"
        patches+=("$name/$(basename "$p")")
    done
}

if [ "$(uname -s)" = Darwin ]; then
    # Homebrew's OpenSSL is keg-only; libtpms' configure probes it with
    # AC_CHECK_LIB, which ignores pkg-config, so it needs the flags too.
    ssl="$(brew --prefix openssl@3)"
    export PKG_CONFIG_PATH="$ssl/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
    export CPPFLAGS="-I$ssl/include ${CPPFLAGS:-}"
    export LDFLAGS="-L$ssl/lib ${LDFLAGS:-}"
fi
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"

rm -rf "$work" "$prefix"
mkdir -p "$work" "$prefix/sources"
patches=()
checkout libtpms "$LIBTPMS_GIT" "$LIBTPMS_TAG" "$LIBTPMS_COMMIT" "$LIBTPMS_VERSION"
checkout swtpm "$SWTPM_GIT" "$SWTPM_TAG" "$SWTPM_COMMIT" "$SWTPM_VERSION"

(cd "$work/libtpms" && ./autogen.sh --prefix="$prefix" --with-openssl --with-tpm2 \
    --disable-static --disable-dependency-tracking)
make -C "$work/libtpms" -j "$jobs"
make -C "$work/libtpms" install

(cd "$work/swtpm" && ./autogen.sh --prefix="$prefix" --with-openssl \
    --without-gnutls --without-cuse --without-seccomp --without-selinux \
    --disable-tests --disable-static --disable-dependency-tracking)
make -C "$work/swtpm/src/swtpm" -j "$jobs"
make -C "$work/swtpm/src/swtpm" install

# The licences, for the app's notices and the bundle.
for name in libtpms swtpm; do
    mkdir -p "$prefix/licenses/$name"
    cp "$work/$name/LICENSE" "$prefix/licenses/$name/"
done

{
    echo "swtpm $SWTPM_VERSION"
    echo "source: $SWTPM_GIT $SWTPM_TAG"
    echo "pin: git commit $SWTPM_COMMIT; with libtpms $LIBTPMS_VERSION, $LIBTPMS_GIT $LIBTPMS_TAG, git commit $LIBTPMS_COMMIT"
    echo "patches: ${patches[*]:-none}"
    echo "built on: $(uname -sm)"
} >"$prefix/PERP-BUILD.txt"
"$prefix/bin/swtpm" --version
echo "installed in $prefix"
