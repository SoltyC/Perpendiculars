// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Helpers shared by the tests that boot QEMU.

use std::path::Path;
use std::process::Command;

/// A FAT disk with `program` as the removable-media bootloader.
pub fn make_esp(path: &Path, program: &Path) -> Result<(), String> {
    let run = |cmd: &mut Command| -> Result<(), String> {
        let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("{cmd:?}: {}", String::from_utf8_lossy(&out.stderr)))
        }
    };
    if !program.is_file() {
        return Err(format!("{} not found", program.display()));
    }
    std::fs::File::create(path)
        .and_then(|f| f.set_len(64 * 1024 * 1024))
        .map_err(|e| e.to_string())?;
    let mkfs = [
        "/usr/sbin/mkfs.vfat",
        "/sbin/mkfs.vfat",
        "/opt/homebrew/sbin/mkfs.fat",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file())
    .unwrap_or("mkfs.vfat");
    let img = path.to_str().unwrap();
    run(Command::new(mkfs).args(["-F", "32", img]))?;
    run(Command::new("mmd").args(["-i", img, "::/EFI", "::/EFI/BOOT"]))?;
    run(Command::new("mcopy")
        .args(["-i", img])
        .arg(program)
        .arg("::/EFI/BOOT/BOOTAA64.EFI"))
}
