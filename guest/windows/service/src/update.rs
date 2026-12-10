// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Replacing the guest tools with new files the Mac sent.
//!
//! Windows will not overwrite a program that is running, but it will rename
//! one. So each file is written beside the old one as `<name>.new`, the
//! running file is renamed to `<name>.old`, and the new one takes its name.
//! The processes keep running the old code until they restart; the `.old`
//! files are removed the next time the service starts.
//!
//! Nothing here is Windows-specific, so it is tested on any OS.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use perp_proto::{TOOLS_FILES, sha256_hex, tools_digest};

/// Files received from the Mac, waiting for `ToolsInstall`.
#[derive(Debug, Default)]
pub struct Staged {
    files: BTreeMap<String, Vec<u8>>,
    error: Option<String>,
}

impl Staged {
    /// Keeps `data` as the new `name`, if it is one of ours and arrived
    /// whole. A bad file spoils the whole update.
    pub fn add(&mut self, name: &str, sha256: &str, data: &[u8]) {
        if !TOOLS_FILES.contains(&name) {
            self.error = Some(format!("{name} is not part of the guest tools"));
        } else if !sha256.eq_ignore_ascii_case(&sha256_hex(data)) {
            self.error = Some(format!("{name} arrived damaged"));
        } else if data.is_empty() {
            self.error = Some(format!("{name} is empty"));
        } else {
            self.files.insert(name.to_string(), data.to_vec());
        }
    }

    /// Everything received since the last call, or why it cannot be used.
    pub fn take(&mut self) -> Result<Vec<(String, Vec<u8>)>, String> {
        let files = std::mem::take(&mut self.files);
        if let Some(e) = self.error.take() {
            return Err(e);
        }
        if files.is_empty() {
            return Err("no files were sent".into());
        }
        Ok(files.into_iter().collect())
    }
}

/// [`tools_digest`] of the tools installed in `dir`.
pub fn installed_digest(dir: &Path) -> String {
    tools_digest(|name| fs::read(dir.join(name)).ok())
}

fn with_suffix(dir: &Path, name: &str, suffix: &str) -> PathBuf {
    dir.join(format!("{name}{suffix}"))
}

/// A free name for the running copy of `name`: `<name>.old`, or
/// `<name>.old-N` while an older copy is still running.
fn old_name(dir: &Path, name: &str) -> PathBuf {
    let first = with_suffix(dir, name, ".old");
    if !first.exists() || fs::remove_file(&first).is_ok() {
        return first;
    }
    (1..)
        .map(|n| with_suffix(dir, name, &format!(".old-{n}")))
        .find(|p| !p.exists() || fs::remove_file(p).is_ok())
        .expect("an unused name")
}

fn write_new(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = fs::File::create(path)?;
    f.write_all(data)?;
    f.sync_all()
}

/// Puts `files` into `dir` in place of the installed ones. Either all of
/// them are replaced or, on an error, the old ones are put back.
pub fn install(dir: &Path, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    install_with(dir, files, &mut |from, to| fs::rename(from, to))
}

type Rename<'a> = dyn FnMut(&Path, &Path) -> std::io::Result<()> + 'a;

fn install_with(
    dir: &Path,
    files: &[(String, Vec<u8>)],
    rename: &mut Rename<'_>,
) -> Result<(), String> {
    for (name, _) in files {
        if !TOOLS_FILES.contains(&name.as_str()) {
            return Err(format!("{name} is not part of the guest tools"));
        }
    }
    // Everything on disk first, so a full disk changes nothing.
    for (i, (name, data)) in files.iter().enumerate() {
        let path = with_suffix(dir, name, ".new");
        if let Err(e) = write_new(&path, data) {
            for (name, _) in &files[..=i] {
                let _ = fs::remove_file(with_suffix(dir, name, ".new"));
            }
            return Err(format!("writing {}: {e}", path.display()));
        }
    }
    // (file, where the old one went) for each file swapped so far.
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for (name, _) in files {
        let current = dir.join(name);
        let new = with_suffix(dir, name, ".new");
        let old = current.exists().then(|| old_name(dir, name));
        let result = match &old {
            Some(old) => rename(&current, old).and_then(|()| {
                rename(&new, &current).inspect_err(|_| {
                    let _ = rename(old, &current);
                })
            }),
            None => rename(&new, &current),
        };
        if let Err(e) = result {
            for (current, old) in done.into_iter().rev() {
                match old {
                    Some(old) => {
                        let _ = rename(&old, &current);
                    }
                    None => {
                        let _ = fs::remove_file(&current);
                    }
                }
            }
            for (name, _) in files {
                let _ = fs::remove_file(with_suffix(dir, name, ".new"));
            }
            return Err(format!("replacing {}: {e}", current.display()));
        }
        done.push((current, old));
    }
    Ok(())
}

/// Notices when a program file is replaced (by [`install`]), so a running
/// program can start its new version.
#[derive(Debug)]
pub struct FileWatch {
    path: PathBuf,
    seen: Option<(u64, std::time::SystemTime)>,
}

impl FileWatch {
    pub fn new(path: PathBuf) -> Self {
        let seen = Self::stamp(&path);
        Self { path, seen }
    }

    fn stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
        let m = fs::metadata(path).ok()?;
        Some((m.len(), m.modified().ok()?))
    }

    /// True once the file is there and differs from when the watch began.
    /// A file missing for a moment (mid-replacement) is not a change.
    pub fn changed(&self) -> bool {
        match (Self::stamp(&self.path), self.seen) {
            (Some(now), Some(seen)) => now != seen,
            (Some(_), None) => true,
            (None, _) => false,
        }
    }
}

/// Removes what earlier updates left in `dir`: copies that were running
/// then, and files that never got installed. Copies still running stay.
pub fn remove_leftovers(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.file_name();
        let Some(file) = file.to_str() else { continue };
        let leftover = TOOLS_FILES.iter().any(|name| {
            file.strip_prefix(name).is_some_and(|rest| {
                rest == ".new"
                    || rest == ".old"
                    || rest
                        .strip_prefix(".old-")
                        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
        });
        if leftover {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE: &str = "perp-service.exe";
    const AGENT: &str = "perp-agent.exe";

    fn files(pairs: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
        pairs
            .iter()
            .map(|(n, d)| (n.to_string(), d.as_bytes().to_vec()))
            .collect()
    }

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn stages_only_whole_files_of_ours() {
        let mut s = Staged::default();
        assert_eq!(s.take().unwrap_err(), "no files were sent");

        s.add(SERVICE, &sha256_hex(b"one"), b"one");
        s.add(AGENT, &sha256_hex(b"two").to_uppercase(), b"two");
        assert_eq!(
            s.take().unwrap(),
            files(&[(AGENT, "two"), (SERVICE, "one")])
        );

        s.add(SERVICE, &sha256_hex(b"one"), b"one");
        s.add(AGENT, &sha256_hex(b"two"), b"tw0");
        assert_eq!(s.take().unwrap_err(), "perp-agent.exe arrived damaged");
        // A failed update leaves nothing behind for the next one.
        assert_eq!(s.take().unwrap_err(), "no files were sent");

        s.add("..\\evil.exe", &sha256_hex(b"x"), b"x");
        assert!(
            s.take()
                .unwrap_err()
                .contains("not part of the guest tools")
        );
    }

    #[test]
    fn replaces_files_and_keeps_running_copies_aside() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::write(d.join(SERVICE), "old service").unwrap();
        fs::write(d.join(AGENT), "old agent").unwrap();
        let before = installed_digest(d);

        install(d, &files(&[(SERVICE, "new service"), (AGENT, "new agent")])).unwrap();
        assert_eq!(read(d, SERVICE), "new service");
        assert_eq!(read(d, AGENT), "new agent");
        assert_eq!(read(d, "perp-service.exe.old"), "old service");
        assert_ne!(installed_digest(d), before);
        assert_eq!(
            installed_digest(d),
            tools_digest(|n| Some(format!("new {}", &n[5..n.len() - 4]).into_bytes()))
        );

        // A second update while the first copies still "run".
        install(d, &files(&[(SERVICE, "newer service")])).unwrap();
        assert_eq!(read(d, SERVICE), "newer service");
        assert_eq!(read(d, "perp-service.exe.old"), "new service");

        fs::write(d.join("notes.txt"), "keep").unwrap();
        fs::write(d.join("perp-agent.exe.old-3"), "x").unwrap();
        fs::write(d.join("perp-agent.exe.new"), "x").unwrap();
        fs::write(d.join("perp-agent.exe.old-x"), "keep").unwrap();
        remove_leftovers(d);
        assert_eq!(
            names(d),
            [
                "notes.txt",
                "perp-agent.exe",
                "perp-agent.exe.old-x",
                "perp-service.exe"
            ]
        );
    }

    #[test]
    fn installs_files_that_were_missing() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path(), &files(&[(AGENT, "agent")])).unwrap();
        assert_eq!(names(dir.path()), [AGENT]);
    }

    #[test]
    fn puts_everything_back_when_a_file_cannot_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::write(d.join(SERVICE), "old service").unwrap();
        fs::write(d.join(AGENT), "old agent").unwrap();
        // The service is swapped, then the agent's new file will not move.
        let mut refuse = |from: &Path, to: &Path| {
            if from.ends_with("perp-agent.exe.new") {
                Err(std::io::Error::other("in use"))
            } else {
                fs::rename(from, to)
            }
        };
        let err = install_with(
            d,
            &files(&[(SERVICE, "new service"), (AGENT, "new agent")]),
            &mut refuse,
        )
        .unwrap_err();
        assert!(err.contains("in use"), "{err}");
        assert_eq!(read(d, SERVICE), "old service");
        assert_eq!(read(d, AGENT), "old agent");
        remove_leftovers(d);
        assert_eq!(names(d), [AGENT, SERVICE]);
    }

    #[test]
    fn notices_a_replaced_program() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::write(d.join(AGENT), "old agent").unwrap();
        let watch = FileWatch::new(d.join(AGENT));
        assert!(!watch.changed());
        fs::rename(d.join(AGENT), d.join("perp-agent.exe.old")).unwrap();
        assert!(!watch.changed(), "missing for a moment");
        install(d, &files(&[(AGENT, "new agent!")])).unwrap();
        assert!(watch.changed());
    }

    #[test]
    fn refuses_names_that_are_not_ours() {
        let dir = tempfile::tempdir().unwrap();
        let err = install(dir.path(), &files(&[("../x.exe", "x")])).unwrap_err();
        assert!(err.contains("not part of the guest tools"));
        assert!(names(dir.path()).is_empty());
    }
}
