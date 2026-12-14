#!/bin/bash
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# Installs Perpendiculars in one step: downloads the latest release's disk
# image, checks it against the release's SHA256SUMS, copies the app into
# Applications and opens it on "Install Windows".
#
#   curl -fsSL https://github.com/SoltyC/Perpendiculars/releases/latest/download/install.sh | bash
#
# Options (after `bash -s --` when piped):
#   --version v0.1.0   that release instead of the latest
#   --dmg FILE         install from a disk image already on the Mac
#   --dir DIR          install into DIR instead of /Applications
#                      (~/Applications when /Applications is not writable)
#   --no-open          do not open the app afterwards
#
# It needs no administrator password and changes nothing outside the app's
# folder, except a perpctl link in /usr/local/bin when that is writable.
set -euo pipefail

repo="SoltyC/Perpendiculars"
version=""
dmg=""
dir=""
open_app=1

say() { printf '%s\n' "$*"; }
die() { printf 'Perpendiculars: %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --version) version=${2:?--version needs a tag, like v0.1.0}; shift 2 ;;
    --dmg) dmg=${2:?--dmg needs a file}; shift 2 ;;
    --dir) dir=${2:?--dir needs a folder}; shift 2 ;;
    --no-open) open_app=0; shift ;;
    -h|--help) say "usage: install.sh [--version v0.1.0] [--dmg FILE] [--dir DIR] [--no-open]"; exit 0 ;;
    *) die "unknown option $1 (see --help)" ;;
  esac
done

# This Mac.
[ "$(uname -s)" = Darwin ] || die "Perpendiculars runs on macOS."
[ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ] ||
  die "Perpendiculars needs a Mac with Apple silicon (M1 or later)."
macos=$(sw_vers -productVersion)
[ "${macos%%.*}" -ge 14 ] || die "Perpendiculars needs macOS 14 Sonoma or later; this Mac has $macos."

tmp=$(mktemp -d)
mnt=""
cleanup() {
  if [ -n "$mnt" ]; then hdiutil detach -quiet "$mnt" 2>/dev/null || true; fi
  rm -rf "$tmp"
}
trap cleanup EXIT

# The disk image, checked.
if [ -n "$dmg" ]; then
  [ -f "$dmg" ] || die "$dmg is not a file."
  sums="$(dirname "$dmg")/SHA256SUMS"
  if [ -f "$sums" ] && grep -q "  $(basename "$dmg")\$" "$sums"; then
    (cd "$(dirname "$dmg")" && grep "  $(basename "$dmg")\$" SHA256SUMS | shasum -a 256 -c -) >/dev/null ||
      die "$dmg does not match SHA256SUMS beside it. Download it again."
    say "Checked $(basename "$dmg") against SHA256SUMS."
  fi
else
  if [ -n "$version" ]; then
    base="https://github.com/$repo/releases/download/$version"
  else
    base="https://github.com/$repo/releases/latest/download"
  fi
  if ! curl -fsL --retry 3 -o "$tmp/SHA256SUMS" "$base/SHA256SUMS"; then
    if [ -n "$version" ]; then
      die "there is no release $version (https://github.com/$repo/releases)."
    fi
    die "no release of Perpendiculars is ready yet (a new one can take half an hour to appear). Until then, build it from source: see https://github.com/$repo#readme"
  fi
  name=$(grep -E '  Perpendiculars-[0-9A-Za-z.+-]+\.dmg$' "$tmp/SHA256SUMS" | head -n 1 | sed 's/^[0-9a-f]*  //')
  [ -n "$name" ] || die "the release has no disk image."
  say "Downloading $name…"
  curl -fL --retry 3 --progress-bar -o "$tmp/$name" "$base/$name" || die "the download failed. Try again."
  (cd "$tmp" && grep "  $name\$" SHA256SUMS | shasum -a 256 -c -) >/dev/null ||
    die "$name does not match the release's SHA256SUMS. Try again; if it keeps failing, tell us at https://github.com/$repo/issues"
  say "Checked $name against the release's SHA256SUMS."
  dmg="$tmp/$name"
fi

# Where it goes.
if [ -z "$dir" ]; then
  if [ -w /Applications ]; then dir=/Applications; else dir="$HOME/Applications"; fi
fi
mkdir -p "$dir"
dir=$(cd "$dir" && pwd)
app="$dir/Perpendiculars.app"

# Replacing the app under running VMs would pull their programs from under
# them.
if pgrep -f "$app/Contents/" >/dev/null 2>&1; then
  die "Perpendiculars or one of its VMs is running from $app. Quit Perpendiculars (it puts the VMs away) and run this again."
fi

mnt="$tmp/mount"
mkdir "$mnt"
hdiutil attach -quiet -nobrowse -readonly -noautoopen -mountpoint "$mnt" "$dmg" ||
  die "could not open $(basename "$dmg")."
[ -d "$mnt/Perpendiculars.app" ] || die "$(basename "$dmg") does not hold Perpendiculars.app."

# Copied beside the old one, then swapped, so a failure leaves the old app.
new="$dir/.Perpendiculars-new.app"
old="$dir/.Perpendiculars-old.app"
rm -rf "$new" "$old"
ditto "$mnt/Perpendiculars.app" "$new"
codesign --verify --deep --strict "$new" 2>/dev/null || {
  rm -rf "$new"
  die "the app's signature does not check out; nothing was installed."
}
[ -e "$app" ] && mv "$app" "$old"
mv "$new" "$app"
rm -rf "$old"
hdiutil detach -quiet "$mnt" || true
mnt=""

perpctl="$app/Contents/MacOS/perpctl"
"$perpctl" --version >/dev/null || die "the installed perpctl does not run."
say "Installed $("$perpctl" --version) in $app."

# perpctl on the PATH, where that needs no password.
if [ -d /usr/local/bin ] && [ -w /usr/local/bin ]; then
  ln -sf "$perpctl" /usr/local/bin/perpctl
  say "Linked perpctl into /usr/local/bin."
elif ! command -v perpctl >/dev/null 2>&1; then
  say "For the command line: export PATH=\"$app/Contents/MacOS:\$PATH\""
fi

if [ "$open_app" = 1 ]; then
  # With no VM yet, straight on to installing Windows.
  if [ "$("$perpctl" list --json 2>/dev/null | tr -d '[:space:]')" = "[]" ]; then
    open "$app" --args --install-windows
    say "Perpendiculars is open: press Install Windows."
  else
    open "$app"
  fi
fi
