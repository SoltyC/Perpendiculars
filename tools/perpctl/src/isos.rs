// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perpctl isos`: the Windows installers and driver discs already on this
//! Mac, so setting up a VM downloads nothing twice. The app's "Install
//! Windows" uses it to find an ISO before it shows Microsoft's download
//! page, and to check what it downloaded.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use perp_unattend::iso::{self, IsoKind};
use perp_vm::paths;
use perp_vm::size::format_size;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Found {
    /// Where the app saves what it downloads (the drivers ISO).
    pub download_dir: PathBuf,
    /// Newest first.
    pub isos: Vec<FoundIso>,
}

#[derive(Debug, Serialize)]
pub struct FoundIso {
    pub path: PathBuf,
    /// "windows-arm64", "windows-x64", "virtio-win" or "other".
    pub kind: &'static str,
    pub size_bytes: u64,
    /// Seconds since 1970.
    pub modified: u64,
    /// A Windows installer's display languages.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    /// A virtio-win ISO's ARM64 Windows 11 drivers, and those it lacks.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub drivers: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_drivers: Vec<String>,
    /// Why it could not be looked into (then `kind` is "other").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Where ISOs usually are: Downloads, the Desktop and the app's own
/// downloads folder.
pub fn default_places() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        v.push(home.join("Downloads"));
        v.push(home.join("Desktop"));
    }
    v.push(paths::downloads_dir());
    v
}

/// Every `.iso` in `places` (folders, not their subfolders, or files),
/// looked into, newest first.
pub fn find(places: &[PathBuf]) -> Found {
    let mut files: Vec<PathBuf> = Vec::new();
    for place in places {
        if place.is_dir() {
            let Ok(entries) = std::fs::read_dir(place) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if is_iso_name(&p) && p.is_file() {
                    files.push(p);
                }
            }
        } else if place.is_file() {
            files.push(place.clone());
        }
    }
    // The same file named twice (a folder and the file in it).
    let mut seen = std::collections::HashSet::new();
    files.retain(|p| seen.insert(std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())));

    let mut isos: Vec<FoundIso> = files.iter().map(|p| look(p)).collect();
    isos.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.path.cmp(&b.path)));
    Found {
        download_dir: paths::downloads_dir(),
        isos,
    }
}

fn is_iso_name(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("iso"))
}

fn look(path: &Path) -> FoundIso {
    let meta = std::fs::metadata(path).ok();
    let mut found = FoundIso {
        path: path.to_path_buf(),
        kind: IsoKind::Other.slug(),
        size_bytes: meta.as_ref().map_or(0, |m| m.len()),
        modified: meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs()),
        languages: Vec::new(),
        drivers: Vec::new(),
        missing_drivers: Vec::new(),
        error: None,
    };
    match iso::inspect(path) {
        Ok(info) => {
            found.kind = info.kind.slug();
            found.languages = info.languages;
            found.drivers = info.drivers;
            found.missing_drivers = info.missing_drivers;
        }
        Err(e) => found.error = Some(e.to_string()),
    }
    found
}

/// One line per ISO, what it is first.
pub fn print(found: &Found) {
    if found.isos.is_empty() {
        println!(
            "No ISO images in Downloads, on the Desktop or in {}.",
            found.download_dir.display()
        );
        return;
    }
    for f in &found.isos {
        let what = match f.kind {
            "windows-arm64" if f.languages.is_empty() => "Windows 11 ARM64".to_string(),
            "windows-arm64" => format!("Windows 11 ARM64 ({})", f.languages.join(", ")),
            "windows-x64" => "Windows for Intel/AMD (no use on Apple silicon)".to_string(),
            "virtio-win" => format!("Drivers (virtio-win: {} ARM64)", f.drivers.len()),
            _ => match &f.error {
                Some(e) => format!("Unreadable ({e})"),
                None => "Other".to_string(),
            },
        };
        println!(
            "{what}\n    {}  {}",
            f.path.display(),
            format_size(f.size_bytes)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_iso_files_count() {
        assert!(is_iso_name(Path::new("/x/Win11_24H2_English_Arm64.ISO")));
        assert!(is_iso_name(Path::new("virtio-win.iso")));
        assert!(!is_iso_name(Path::new("Win11.iso.crdownload")));
        assert!(!is_iso_name(Path::new("notes.txt")));
    }

    #[test]
    fn something_else_named_iso_is_other() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("broken.iso"), "not an image").unwrap();
        std::fs::write(tmp.path().join("readme.txt"), "x").unwrap();
        let found = find(&[tmp.path().to_path_buf()]);
        assert_eq!(found.isos.len(), 1);
        let iso = &found.isos[0];
        assert_eq!(iso.kind, "other");
        assert_eq!(iso.size_bytes, 12);
        // No ISO tool here, a tool that refused it, or one that found
        // nothing in it: "other" either way, never a Windows installer.
        assert!(iso.languages.is_empty() && iso.drivers.is_empty());
    }
}
