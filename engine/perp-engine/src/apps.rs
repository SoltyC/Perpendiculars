// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Mac files as Windows sees them: a file in a shared folder has a path in
//! Windows, on the drive the guest tools mapped (`Z:\Documents\a.docx`) or,
//! before that, on the file server (`\\10.0.2.4\Home\Documents\a.docx`).

use std::path::{Component, Path, PathBuf};

use perp_proto::MappedFolder;

/// A shared folder: its share name and the Mac folder, both as served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareLocation {
    pub share: String,
    pub folder: PathBuf,
}

/// Characters a Windows file name cannot have.
const NOT_IN_WINDOWS_NAMES: &[char] = &['\\', ':', '*', '?', '"', '<', '>', '|'];

/// Why a Mac file has no Windows path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    /// Not inside any shared folder.
    NotShared(PathBuf),
    /// A name Windows cannot show as it is (Samba would mangle it).
    BadName { path: PathBuf, name: String },
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotShared(p) => write!(
                f,
                "{} is not in a folder shared with Windows (perpctl share add, or Settings > Sharing in the app)",
                p.display()
            ),
            Self::BadName { path, name } => write!(
                f,
                "Windows cannot open {}: the name \"{name}\" has a character Windows does not allow in names, or ends with a dot or space",
                path.display()
            ),
        }
    }
}

/// The Windows path of `file` (absolute, symbolic links resolved, as
/// [`std::fs::canonicalize`] gives it). `shares`' folders are resolved the
/// same way; `mapped` is what the guest tools reported, `server` the file
/// server's address. The deepest shared folder holding the file wins.
pub fn windows_path(
    file: &Path,
    shares: &[ShareLocation],
    mapped: &[MappedFolder],
    server: &str,
) -> Result<String, PathError> {
    let (share, rest) = shares
        .iter()
        .filter_map(|s| relative_to(file, &s.folder).map(|rest| (s, rest)))
        .max_by_key(|(s, _)| s.folder.components().count())
        .ok_or_else(|| PathError::NotShared(file.to_path_buf()))?;
    let mut names = Vec::new();
    for c in &rest {
        let name = c.to_string_lossy();
        let bad = name.contains(NOT_IN_WINDOWS_NAMES)
            || name.chars().any(char::is_control)
            || name.ends_with(['.', ' '])
            || c.to_str().is_none();
        if bad {
            return Err(PathError::BadName {
                path: file.to_path_buf(),
                name: name.into_owned(),
            });
        }
        names.push(name.into_owned());
    }
    let root = mapped
        .iter()
        .find(|m| m.share == share.share)
        .and_then(|m| m.drive.as_deref())
        .filter(|d| is_drive(d))
        .map(|d| format!("{}\\", &d[..2]))
        .unwrap_or_else(|| format!(r"\\{server}\{}\", share.share));
    Ok(format!("{root}{}", names.join("\\")))
}

fn is_drive(d: &str) -> bool {
    let b = d.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// `file`'s names below `folder`, if it is inside it. Mac disks usually
/// ignore case, so a path typed in another case still matches.
fn relative_to(file: &Path, folder: &Path) -> Option<Vec<std::ffi::OsString>> {
    let normal = |p: &Path| -> Option<Vec<std::ffi::OsString>> {
        p.components()
            .filter(|c| !matches!(c, Component::RootDir | Component::CurDir))
            .map(|c| match c {
                Component::Normal(n) => Some(n.to_os_string()),
                _ => None,
            })
            .collect()
    };
    let file = normal(file)?;
    let folder = normal(folder)?;
    if file.len() < folder.len() {
        return None;
    }
    let same = |a: &std::ffi::OsString, b: &std::ffi::OsString| {
        a == b
            || a.to_str()
                .zip(b.to_str())
                .is_some_and(|(a, b)| a.to_lowercase() == b.to_lowercase())
    };
    folder
        .iter()
        .zip(&file)
        .all(|(a, b)| same(a, b))
        .then(|| file[folder.len()..].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shares() -> Vec<ShareLocation> {
        vec![
            ShareLocation {
                share: "Home".into(),
                folder: "/Users/ada".into(),
            },
            ShareLocation {
                share: "Projects".into(),
                folder: "/Users/ada/Code/projects".into(),
            },
            ShareLocation {
                share: "Photos".into(),
                folder: "/Volumes/Photos".into(),
            },
        ]
    }

    fn mapped(share: &str, drive: Option<&str>) -> MappedFolder {
        MappedFolder {
            share: share.into(),
            drive: drive.map(String::from),
            error: None,
        }
    }

    #[test]
    fn files_get_their_drive_or_server_path() {
        let m = [mapped("Home", Some("Z:")), mapped("Projects", None)];
        let path = |p: &str| windows_path(Path::new(p), &shares(), &m, "10.0.2.4");
        assert_eq!(
            path("/Users/ada/Documents/Q3 100%D plan.docx").unwrap(),
            r"Z:\Documents\Q3 100%D plan.docx"
        );
        assert_eq!(path("/Users/ada").unwrap(), r"Z:\");
        // The deepest share wins; not mapped yet: through the server.
        assert_eq!(
            path("/Users/ada/Code/projects/app/main.rs").unwrap(),
            r"\\10.0.2.4\Projects\app\main.rs"
        );
        assert_eq!(
            path("/Volumes/Photos/2026/ünïcode.jpg").unwrap(),
            r"\\10.0.2.4\Photos\2026\ünïcode.jpg"
        );
        // Typed in another case (Mac disks ignore it).
        assert_eq!(path("/users/ADA/a.txt").unwrap(), r"Z:\a.txt");
    }

    #[test]
    fn files_outside_or_unnameable_are_refused() {
        let path = |p: &str| windows_path(Path::new(p), &shares(), &[], "10.0.2.4");
        assert!(matches!(
            path("/Users/bob/a.txt"),
            Err(PathError::NotShared(_))
        ));
        assert!(matches!(
            path("/Users/adam/a.txt"),
            Err(PathError::NotShared(_))
        ));
        assert!(matches!(path("/Users"), Err(PathError::NotShared(_))));
        assert!(matches!(
            path("/Users/ada/../bob"),
            Err(PathError::NotShared(_))
        ));
        for bad in [
            "/Users/ada/a:b.txt",
            "/Users/ada/what?.txt",
            "/Users/ada/dir./a.txt",
            "/Users/ada/trailing ",
            "/Users/ada/back\\slash",
        ] {
            let e = path(bad).unwrap_err();
            assert!(matches!(e, PathError::BadName { .. }), "{bad}");
            assert!(e.to_string().contains("Windows cannot open"), "{e}");
        }
        assert!(
            path("/Users/bob/a.txt")
                .unwrap_err()
                .to_string()
                .contains("not in a folder shared with Windows")
        );
    }

    #[test]
    fn a_strange_drive_report_falls_back_to_the_server() {
        let m = [mapped("Home", Some("nonsense"))];
        assert_eq!(
            windows_path(Path::new("/Users/ada/a"), &shares(), &m, "10.0.2.4").unwrap(),
            r"\\10.0.2.4\Home\a"
        );
    }
}
