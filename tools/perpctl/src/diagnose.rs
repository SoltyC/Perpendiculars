// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perpctl diagnose`: everything needed to understand a problem with one
//! VM, in one plain-text file a person can read before sending it.
//!
//! It holds versions, the setup checks, the VM's settings and state, the
//! names and sizes of the bundle's files, and the end of each log. Never the
//! disk, the TPM's state, the setup disc (it holds the Windows password) or
//! anything else's contents; the Mac user's home folder is written as `~`.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

/// How much of each log goes in.
pub const LOG_LINES: usize = 400;

/// One titled part of the report.
pub struct Part {
    pub title: String,
    pub body: String,
}

impl Part {
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
        }
    }
}

/// The report: each part under a heading, with `home` (the Mac user's home
/// folder) written as `~`.
pub fn render(heading: &str, parts: &[Part], home: Option<&str>) -> String {
    let mut out = format!("{heading}\n{}\n", "=".repeat(heading.chars().count()));
    for p in parts {
        let body = p.body.trim_end();
        let _ = write!(
            out,
            "\n## {}\n\n{}\n",
            p.title,
            if body.is_empty() { "(empty)" } else { body }
        );
    }
    match home {
        Some(h) if h.len() > 1 => redact_home(&out, h.trim_end_matches('/')),
        _ => out,
    }
}

/// `text` with `home` (and only whole path components of it) written as `~`.
fn redact_home(text: &str, home: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(home) {
        let after = &rest[i + home.len()..];
        let whole = after.is_empty()
            || !after
                .starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '-' || c == '.');
        out.push_str(&rest[..i]);
        out.push_str(if whole { "~" } else { home });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Every file under `root` with its size (allocated and apparent: disks are
/// sparse), one per line, sorted; links are listed, not followed.
pub fn file_list(root: &Path) -> String {
    let mut lines = Vec::new();
    walk(root, root, &mut lines);
    lines.sort();
    lines.join("\n")
}

fn walk(root: &Path, dir: &Path, lines: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            lines.push(format!("{rel}/"));
            walk(root, &path, lines);
        } else if meta.file_type().is_symlink() {
            lines.push(format!("{rel} -> (link)"));
        } else {
            use std::os::unix::fs::MetadataExt;
            let used = meta.blocks() * 512;
            lines.push(format!(
                "{rel}  {} ({} used)",
                perp_vm::size::format_size(meta.len()),
                perp_vm::size::format_size(used)
            ));
        }
    }
}

/// The end of the log at `path`, or a note that there is none.
pub fn log_part(title: &str, path: &Path) -> Part {
    let body = if path.exists() {
        perp_qemu::vm::tail(path, LOG_LINES)
    } else {
        "(no such log)".into()
    };
    Part::new(format!("{title} (last {LOG_LINES} lines)"), body)
}

/// The report's file name: the VM's name and the time, safe in any folder.
pub fn file_name(vm: &str, utc: &str) -> String {
    let safe: String = vm
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stamp: String = utc
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(12)
        .collect();
    format!("Perpendiculars diagnostics - {} - {stamp}.txt", safe.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_the_home_folder_as_a_tilde() {
        let parts = [
            Part::new(
                "Logs",
                "opened /Users/ana/VMs/Win.perpvm/disk.img\n/Users/anabel/x\n",
            ),
            Part::new("Empty", "  \n"),
        ];
        let text = render("Diagnostics: Win", &parts, Some("/Users/ana/"));
        assert!(text.starts_with("Diagnostics: Win\n================\n"));
        assert!(text.contains("## Logs\n\nopened ~/VMs/Win.perpvm/disk.img\n/Users/anabel/x\n"));
        assert!(text.contains("## Empty\n\n(empty)\n"));
        // No home folder known: nothing changes.
        assert!(render("x", &parts, None).contains("/Users/ana/VMs"));
    }

    #[test]
    fn lists_files_without_reading_them() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("logs")).unwrap();
        fs::write(tmp.path().join("logs/engine.log"), "hello").unwrap();
        fs::write(tmp.path().join("config.json"), "{}").unwrap();
        std::os::unix::fs::symlink("/nowhere", tmp.path().join("link")).unwrap();
        let list = file_list(tmp.path());
        let lines: Vec<&str> = list.lines().collect();
        assert!(lines[0].starts_with("config.json  2 B ("), "{list}");
        assert_eq!(lines[1], "link -> (link)");
        assert_eq!(lines[2], "logs/");
        assert!(lines[3].starts_with("logs/engine.log  5 B ("));
        assert!(!list.contains("hello"));
    }

    #[test]
    fn names_the_file_by_vm_and_time() {
        assert_eq!(
            file_name("Win 11/ARM", "2026-12-10 07:05:33 UTC"),
            "Perpendiculars diagnostics - Win 11_ARM - 202612100705.txt"
        );
    }

    #[test]
    fn says_when_a_log_is_missing() {
        let p = log_part("QEMU", Path::new("/nonexistent/qemu.log"));
        assert_eq!(p.title, format!("QEMU (last {LOG_LINES} lines)"));
        assert_eq!(p.body, "(no such log)");
    }
}
