// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Shared folders: which drive letter each Mac folder gets.
//!
//! The engine serves the folders over SMB inside the VM's private network
//! and sends `SharedFolders` with the server and a logon that is new each
//! time the VM starts. `perp-agent` maps each folder as a drive for the
//! logged-on user, labelled "Mac <name>" in File Explorer. A folder keeps the
//! letter it had; new ones take the highest free letter from Z: down.
//! The Windows calls live in `agent.rs`; this is the part that can be tested
//! anywhere.

use std::collections::{BTreeMap, BTreeSet};

/// Letters never handed out: floppies, and C: for Windows.
const FIRST_LETTER: char = 'D';

/// `\\server\share`.
pub fn unc(server: &str, share: &str) -> String {
    format!(r"\\{server}\{share}")
}

/// The share named by a UNC path on `server`, if it is one
/// (case-insensitive, as Windows compares them).
pub fn share_of(server: &str, remote: &str) -> Option<String> {
    let prefix = format!(r"\\{server}\");
    // By bytes, not chars: a drive mapped to a server with a non-ASCII
    // name must not split a character.
    let head = remote.as_bytes().get(..prefix.len())?;
    if remote.len() > prefix.len() && head.eq_ignore_ascii_case(prefix.as_bytes()) {
        // The prefix is ASCII and matched, so this is a char boundary.
        Some(remote[prefix.len()..].trim_end_matches('\\').to_string())
    } else {
        None
    }
}

/// File Explorer's per-drive key, under
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\MountPoints2`,
/// whose `_LabelFromReg` value names a network drive.
pub fn label_key(server: &str, share: &str) -> String {
    format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\MountPoints2\##{server}#{}",
        share.replace('\\', "#")
    )
}

/// Picks a letter for each share. `previous` maps share names (any case)
/// to the letters they had; `used` is every letter taken by something else.
/// A share gets `None` when no letter is free.
pub fn assign_letters(
    shares: &[String],
    previous: &BTreeMap<String, char>,
    used: &BTreeSet<char>,
) -> Vec<(String, Option<char>)> {
    let mut taken: BTreeSet<char> = used.iter().map(char::to_ascii_uppercase).collect();
    let previous: BTreeMap<String, char> = previous
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.to_ascii_uppercase()))
        .collect();
    let mut out: Vec<(String, Option<char>)> = Vec::new();
    // First, shares that keep their letters.
    for share in shares {
        let letter = previous
            .get(&share.to_ascii_lowercase())
            .copied()
            .filter(|l| !taken.contains(l));
        if let Some(l) = letter {
            taken.insert(l);
        }
        out.push((share.clone(), letter));
    }
    // Then the rest, from Z: down.
    for (_, letter) in out.iter_mut().filter(|(_, l)| l.is_none()) {
        *letter = ('A'..='Z')
            .rev()
            .filter(|c| *c >= FIRST_LETTER)
            .find(|c| !taken.contains(c));
        if let Some(l) = letter {
            taken.insert(*l);
        }
    }
    out
}

/// Errors from `WNetAddConnection2W` that mean "not reachable yet" (the
/// network is still starting), worth trying again.
pub fn is_transient_error(code: u32) -> bool {
    const ERROR_BAD_NETPATH: u32 = 53;
    const ERROR_NETNAME_DELETED: u32 = 64;
    const ERROR_UNEXP_NET_ERR: u32 = 59;
    const ERROR_NO_NET_OR_BAD_PATH: u32 = 1222;
    const ERROR_NETWORK_UNREACHABLE: u32 = 1231;
    const ERROR_HOST_UNREACHABLE: u32 = 1232;
    const ERROR_CONNECTION_REFUSED: u32 = 1225;
    matches!(
        code,
        ERROR_BAD_NETPATH
            | ERROR_NETNAME_DELETED
            | ERROR_UNEXP_NET_ERR
            | ERROR_NO_NET_OR_BAD_PATH
            | ERROR_NETWORK_UNREACHABLE
            | ERROR_HOST_UNREACHABLE
            | ERROR_CONNECTION_REFUSED
    )
}

/// Letters set in a `GetLogicalDrives` bit mask.
pub fn letters_in_mask(mask: u32) -> BTreeSet<char> {
    (0..26)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| (b'A' + i as u8) as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn paths_and_labels() {
        assert_eq!(unc("10.0.2.4", "Home"), r"\\10.0.2.4\Home");
        assert_eq!(
            share_of("10.0.2.4", r"\\10.0.2.4\Home"),
            Some("Home".into())
        );
        assert_eq!(
            share_of("10.0.2.4", r"\\10.0.2.4\My Files\"),
            Some("My Files".into())
        );
        assert_eq!(share_of("10.0.2.4", r"\\10.0.2.40\Home"), None);
        assert_eq!(share_of("10.0.2.4", r"\\other\Home"), None);
        assert_eq!(share_of("10.0.2.4", r"\\10.0.2.4\"), None);
        // Other drives the user mapped, with non-ASCII server names.
        assert_eq!(share_of("10.0.2.4", r"\\NAS-Zürich\Home"), None);
        assert_eq!(share_of("10.0.2.4", r"\\server-Zür\Home"), None);
        assert_eq!(share_of("10.0.2.4", "ü"), None);
        assert_eq!(
            label_key("10.0.2.4", "Home"),
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\MountPoints2\##10.0.2.4#Home"
        );
    }

    #[test]
    fn transient_errors() {
        assert!(is_transient_error(53)); // network path not found
        assert!(is_transient_error(1231));
        assert!(!is_transient_error(5)); // access denied
        assert!(!is_transient_error(86)); // wrong password
        assert!(!is_transient_error(1219)); // credential conflict
    }

    #[test]
    fn letters_from_z_down_keeping_old_ones() {
        let used = letters_in_mask(0b100); // C:
        assert_eq!(used, BTreeSet::from(['C']));
        let previous = BTreeMap::from([("home".to_string(), 'x')]);
        let got = assign_letters(&names(&["Music", "Home", "Work"]), &previous, &used);
        assert_eq!(
            got,
            vec![
                ("Music".to_string(), Some('Z')),
                ("Home".to_string(), Some('X')),
                ("Work".to_string(), Some('Y')),
            ]
        );
    }

    #[test]
    fn taken_letters_are_skipped_and_can_run_out() {
        // Everything from D: to Y: is taken.
        let mut used: BTreeSet<char> = ('C'..='Y').collect();
        let previous = BTreeMap::from([("Home".to_string(), 'E')]);
        let got = assign_letters(&names(&["Home", "Work"]), &previous, &used);
        // E: belongs to something else now, so Home moves to Z:.
        assert_eq!(got[0], ("Home".to_string(), Some('Z')));
        assert_eq!(got[1], ("Work".to_string(), None));
        used.clear();
        let got = assign_letters(&names(&["A", "B"]), &BTreeMap::new(), &used);
        assert_eq!(got[0].1, Some('Z'));
        assert_eq!(got[1].1, Some('Y'));
    }
}
