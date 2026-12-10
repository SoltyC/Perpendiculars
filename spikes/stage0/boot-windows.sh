#!/bin/bash
# Stage 0 spike: boot Windows 11 ARM64 on Apple silicon with QEMU + HVF.
#
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
#
# This is a throwaway experiment to prove the platform described in
# docs/ARCHITECTURE.md §5 works on real hardware. It is NOT the product.
#
# Usage:
#   ./boot-windows.sh setup  <Win11_ARM64.iso> [virtio-win.iso]   create the VM and start the installer
#   ./boot-windows.sh run                                         boot the installed VM
#   ./boot-windows.sh clean                                       delete the VM (asks first)
#
# Environment overrides: PERP_SPIKE_DIR (default ~/PerpendicularsSpike),
# PERP_CPUS (default 4), PERP_RAM (default 8G), PERP_DISK (default 64G).

set -euo pipefail

SPIKE_DIR="${PERP_SPIKE_DIR:-$HOME/PerpendicularsSpike}"
CPUS="${PERP_CPUS:-4}"
RAM="${PERP_RAM:-8G}"
DISK_SIZE="${PERP_DISK:-64G}"

DISK="$SPIKE_DIR/disk.img"
VARS="$SPIKE_DIR/efi-vars.fd"
TPM_DIR="$SPIKE_DIR/tpm"
TPM_SOCK="$TPM_DIR/swtpm-sock"
ISO_LINKS="$SPIKE_DIR/media"
LOG="$SPIKE_DIR/qemu.log"

die() { echo "error: $*" >&2; exit 1; }
info() { echo "==> $*"; }

check_host() {
    [[ "$(uname -s)" == "Darwin" && "$(uname -m)" == "arm64" ]] \
        || die "this spike runs on Apple silicon Macs only"
    command -v brew >/dev/null || die "install Homebrew first: https://brew.sh"
    for pkg in qemu swtpm; do
        if ! brew list --formula "$pkg" >/dev/null 2>&1; then
            info "installing $pkg with Homebrew"
            brew install "$pkg"
        fi
    done
    QEMU_SHARE="$(brew --prefix qemu)/share/qemu"
    FW_CODE="$QEMU_SHARE/edk2-aarch64-code.fd"
    FW_VARS_TEMPLATE="$QEMU_SHARE/edk2-arm-vars.fd"
    [[ -f "$FW_CODE" ]] || die "UEFI firmware not found at $FW_CODE"
    [[ -f "$FW_VARS_TEMPLATE" ]] || die "UEFI vars template not found at $FW_VARS_TEMPLATE"
}

start_tpm() {
    mkdir -p "$TPM_DIR"
    if [[ -S "$TPM_SOCK" ]] && pgrep -f "swtpm socket.*$TPM_DIR" >/dev/null; then
        return
    fi
    rm -f "$TPM_SOCK"
    info "starting software TPM 2.0 (swtpm)"
    swtpm socket --tpm2 \
        --tpmstate dir="$TPM_DIR" \
        --ctrl type=unixio,path="$TPM_SOCK" \
        --log file="$TPM_DIR/swtpm.log",level=5 \
        --daemon
    for _ in $(seq 1 50); do
        [[ -S "$TPM_SOCK" ]] && return
        sleep 0.1
    done
    die "swtpm did not create $TPM_SOCK (see $TPM_DIR/swtpm.log)"
}

stop_tpm() {
    pkill -f "swtpm socket.*$TPM_DIR" 2>/dev/null || true
}

# Platform from ARCHITECTURE.md §5, picked so Windows installs with inbox drivers:
#   NVMe boot disk, xHCI + USB keyboard/tablet, ramfb display, HD Audio,
#   TPM 2.0, UEFI. virtio-net needs NetKVM from the virtio-win ISO.
run_qemu() {
    # ${media[@]+...} below keeps macOS bash 3.2 happy with an empty array under set -u.
    local -a media=()
    if [[ -e "$ISO_LINKS/windows.iso" ]]; then
        media+=(-drive "if=none,id=win,file=$ISO_LINKS/windows.iso,media=cdrom,readonly=on"
                -device "usb-storage,drive=win,removable=on,bootindex=0")
    fi
    if [[ -e "$ISO_LINKS/virtio-win.iso" ]]; then
        media+=(-drive "if=none,id=drivers,file=$ISO_LINKS/virtio-win.iso,media=cdrom,readonly=on"
                -device "usb-storage,drive=drivers,removable=on")
    fi

    start_tpm
    trap stop_tpm EXIT

    info "booting: $CPUS vCPUs, $RAM RAM, log in $LOG"
    qemu-system-aarch64 \
        -name "Perpendiculars spike" \
        -machine virt,gic-version=3 \
        -accel hvf \
        -cpu host \
        -smp "$CPUS" \
        -m "$RAM" \
        -drive "if=pflash,format=raw,readonly=on,file=$FW_CODE" \
        -drive "if=pflash,format=raw,file=$VARS" \
        -chardev "socket,id=chrtpm,path=$TPM_SOCK" \
        -tpmdev "emulator,id=tpm0,chardev=chrtpm" \
        -device "tpm-tis-device,tpmdev=tpm0,ppi=off" \
        -drive "if=none,id=nvme0,file=$DISK,format=raw,discard=unmap,detect-zeroes=unmap" \
        -device "nvme,drive=nvme0,serial=PERP0001,bootindex=1" \
        -device qemu-xhci \
        -device usb-kbd \
        -device usb-tablet \
        ${media[@]+"${media[@]}"} \
        -device ramfb \
        -display cocoa \
        -audiodev coreaudio,id=snd0 \
        -device intel-hda \
        -device hda-duplex,audiodev=snd0 \
        -netdev user,id=net0 \
        -device virtio-net-pci,netdev=net0 \
        -rtc base=localtime \
        -D "$LOG" \
        "$@"
}

cmd_setup() {
    local win_iso="${1:-}" drivers_iso="${2:-}"
    [[ -n "$win_iso" ]] || die "usage: $0 setup <Win11_ARM64.iso> [virtio-win.iso]"
    [[ -f "$win_iso" ]] || die "not found: $win_iso"
    [[ -z "$drivers_iso" || -f "$drivers_iso" ]] || die "not found: $drivers_iso"
    check_host
    [[ ! -e "$DISK" ]] || die "$DISK already exists; use 'run', or 'clean' first"

    mkdir -p "$SPIKE_DIR" "$ISO_LINKS"
    ln -sf "$(cd "$(dirname "$win_iso")" && pwd)/$(basename "$win_iso")" "$ISO_LINKS/windows.iso"
    if [[ -n "$drivers_iso" ]]; then
        ln -sf "$(cd "$(dirname "$drivers_iso")" && pwd)/$(basename "$drivers_iso")" "$ISO_LINKS/virtio-win.iso"
    fi

    info "creating $DISK_SIZE sparse raw disk (uses space only as Windows writes)"
    qemu-img create -f raw "$DISK" "$DISK_SIZE" >/dev/null
    cp "$FW_VARS_TEMPLATE" "$VARS"

    cat <<'EOF'

The installer is starting.
  * When you see "Press any key to boot from CD or DVD", click the window and
    press a key quickly. If you miss it, type "exit" at the UEFI shell, pick
    Boot Manager, and choose the first USB device.
  * Windows has no network driver yet. On the "Let's connect you to a network"
    screen, press Shift+F10 and try:  start ms-cxh:localonly
    (or:  OOBE\BYPASSNRO). Then install NetKVM afterwards from the virtio-win
    disc (Device Manager > Ethernet Controller > Update driver > browse the
    disc).
  * Write down what worked and what didn't in spikes/stage0/CHECKLIST.md.

EOF
    run_qemu
}

cmd_run() {
    check_host
    [[ -e "$DISK" ]] || die "no VM yet; run '$0 setup <iso>' first"
    run_qemu
}

cmd_clean() {
    [[ -d "$SPIKE_DIR" ]] || { echo "nothing to clean"; return; }
    read -r -p "Delete the spike VM in $SPIKE_DIR? [y/N] " answer
    [[ "$answer" == [yY] ]] || { echo "kept"; return; }
    stop_tpm
    rm -rf "$SPIKE_DIR"
    echo "deleted $SPIKE_DIR"
}

case "${1:-}" in
    setup) shift; cmd_setup "$@" ;;
    run) shift; cmd_run "$@" ;;
    clean) cmd_clean ;;
    *) sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'; exit 1 ;;
esac
