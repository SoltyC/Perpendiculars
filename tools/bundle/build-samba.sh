#!/usr/bin/env bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Builds the Samba that Perpendiculars ships: the release pinned in
# tools/bundle/samba.pin (checked against its SHA-256), with our patches
# (tools/bundle/patches/samba/*.patch, in name order), as a plain file
# server: smbd, pdbedit, the RPC server for share lists (samba-dcerpcd and
# its rpcd_* helpers) and smbclient for tests. No AD domain controller, no
# LDAP, no printing, no winbind, no Python modules; every module is built
# in, so nothing is looked up under the build's paths once it is bundled.
#
#   tools/bundle/build-samba.sh [PREFIX]
#
# Installs into PREFIX (default: build/samba-prefix):
#   bin/ sbin/ libexec/samba/ lib/   licenses/   PERP-BUILD.txt
# tools/bundle/bundle-macos-tools.py --samba PREFIX takes it from there.
#
# Kerberos is MIT's (Homebrew's krb5 on macOS, as Homebrew's own Samba does),
# not the embedded Heimdal, which is for domain controllers.
# macOS: brew install gnutls krb5 bison readline pkgconf (Python 3, Perl and
#   flex come with the system and Xcode's tools; macOS's own readline is
#   libedit, which smbclient's line editing doesn't compile against)
# Linux (to try the build): apt-get install libgnutls28-dev libkrb5-dev
#   pkg-config python3 perl bison flex
# The source archive is kept in $PERP_SOURCE_CACHE (default build/sources).
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
prefix="$(mkdir -p "${1:-$root/build/samba-prefix}" && cd "${1:-$root/build/samba-prefix}" && pwd)"
cache="$(mkdir -p "${PERP_SOURCE_CACHE:-$root/build/sources}" && cd "${PERP_SOURCE_CACHE:-$root/build/sources}" && pwd)"
work="${SAMBA_WORK:-$root/build/samba-work}"
jobs="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)"

# shellcheck source=samba.pin
. "$here/samba.pin"

sha256() {
    if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1
    else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

# fetch URL SHA256: the archive in the cache, checked.
fetch() {
    local file="$cache/$(basename "$1")"
    if [ ! -f "$file" ] || [ "$(sha256 "$file")" != "$2" ]; then
        echo "downloading $1" >&2
        curl --fail --location --retry 5 --silent --show-error -o "$file.part" "$1"
        mv "$file.part" "$file"
    fi
    local got
    got="$(sha256 "$file")"
    if [ "$got" != "$2" ]; then
        echo "$file: SHA-256 is $got, samba.pin says $2" >&2
        exit 1
    fi
    echo "$file"
}
archive="$(fetch "$SAMBA_URL" "$SAMBA_SHA256")"
yapp="$(fetch "$PARSE_YAPP_URL" "$PARSE_YAPP_SHA256")"

rm -rf "$work"
mkdir -p "$work"
tar -xf "$archive" -C "$work"
tar -xf "$yapp" -C "$work"
export PERL5LIB="$work/$(basename "$yapp" .tar.gz)/lib${PERL5LIB:+:$PERL5LIB}"
src="$work/samba-$SAMBA_VERSION"
patches=()
for p in "$here"/patches/samba/*.patch; do
    [ -e "$p" ] || continue
    echo "applying $(basename "$p")"
    patch -d "$src" -p1 --forward --batch <"$p"
    patches+=("$(basename "$p")")
done

if [ "$(uname -s)" = Darwin ]; then
    # macOS's own krb5-config is Apple's Heimdal shim; its bison is too old.
    krb5="$(brew --prefix krb5)"
    export PATH="$krb5/bin:$(brew --prefix bison)/bin:$PATH"
    export KRB5_CONFIG="$krb5/bin/krb5-config"
    export PKG_CONFIG_PATH="$krb5/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
    # Not every Samba target takes gnutls' flags from pkg-config; Homebrew's
    # own builds get its include folder from its compiler wrapper.
    brew_prefix="$(brew --prefix)"
    readline="$(brew --prefix readline)"
    export CFLAGS="-I$readline/include -I$brew_prefix/include${CFLAGS:+ $CFLAGS}"
    export LDFLAGS="-L$readline/lib -L$brew_prefix/lib${LDFLAGS:+ $LDFLAGS}"
fi

rm -rf "$prefix"
mkdir -p "$prefix"
(cd "$src" && ./configure \
    --prefix="$prefix" \
    --with-system-mitkrb5 \
    --disable-python \
    --without-ad-dc \
    --without-ads \
    --without-ldap \
    --without-winbind \
    --without-json \
    --without-libarchive \
    --without-acl-support \
    --without-pam \
    --without-quotas \
    --without-utmp \
    --without-syslog \
    --without-lttng \
    --without-regedit \
    --without-ldb-lmdb \
    --without-gpgme \
    --without-systemd \
    --without-automount \
    --without-winexe \
    --disable-avahi \
    --disable-wsp \
    --disable-cups \
    --disable-iprint \
    --disable-spotlight \
    --disable-glusterfs \
    --disable-cephfs \
    --bundled-libraries=ALL \
    --with-static-modules=ALL \
    --with-shared-modules='!FORCED')
make -C "$src" -j "$jobs"
make -C "$src" install

if [ "$(uname -s)" = Darwin ]; then
    # Waf's install relinks the programs against the installed libraries,
    # but not every one: rpcd_winreg kept a library's path in the build
    # folder. Point such references at the installed copy so the prefix
    # stands on its own (CI caches it without the build folder), sign again
    # (changing load commands breaks the signature), and check none remain.
    macho() {
        find "$prefix" -type f \( -perm -u+x -o -name '*.dylib' \) | while read -r f; do
            file -b "$f" | grep Mach-O >/dev/null && echo "$f" || true
        done
    }
    macho | while read -r f; do
        changed=
        id="$(otool -D "$f" | tail -n +2)"
        case "$id" in
        "$work"/*) install_name_tool -id "$f" "$f"; changed=1 ;;
        esac
        for dep in $(otool -L "$f" | awk -v id="$id" 'NR > 1 && $1 != id { print $1 }' | grep -F "$work/" || true); do
            installed="$(find "$prefix/lib" -name "$(basename "$dep")" -print -quit)"
            if [ -z "$installed" ]; then
                echo "$f: $dep was not installed" >&2
                exit 1
            fi
            install_name_tool -change "$dep" "$installed" "$f"
            changed=1
        done
        if [ -n "$changed" ]; then
            echo "relinked $f"
            codesign --force --sign - "$f"
        fi
    done
    leftover="$(macho | while read -r f; do otool -l "$f" | grep -F "$work/" >/dev/null && echo "$f" || true; done)"
    if [ -n "$leftover" ]; then
        echo "still pointing into $work:" >&2
        echo "$leftover" >&2
        exit 1
    fi
fi

# The licences, for the app's notices and the bundle.
mkdir -p "$prefix/licenses"
cp "$src/COPYING" "$prefix/licenses/"

{
    echo "Samba $SAMBA_VERSION"
    echo "source: $SAMBA_URL"
    echo "sha256: $SAMBA_SHA256"
    echo "patches: ${patches[*]:-none}"
    echo "built on: $(uname -sm)"
} >"$prefix/PERP-BUILD.txt"
"$prefix/sbin/smbd" --version
echo "installed in $prefix"
