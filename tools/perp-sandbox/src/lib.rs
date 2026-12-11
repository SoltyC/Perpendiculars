// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perp-sandbox`: runs one of Perpendiculars' helpers inside its macOS
//! Seatbelt profile (docs/decisions/0005-protecting-the-mac.md).
//!
//! ```text
//! perp-sandbox --profile swtpm --param TPM_DIR=/path ... -- /path/to/swtpm ARGS...
//! ```
//!
//! It turns core dumps off, applies the profile with
//! `sandbox_init_with_parameters` (paths come in as parameters, never
//! pasted into the profile's text), then becomes the program with `exec`.
//! Open file descriptors pass through, so the engine can hand over sockets
//! and logs the program could not open itself.
//!
//! Every profile starts from `(deny default)`. Besides the parameters
//! given, each gets `PROGRAM` (the program's real path, the only one it may
//! run) and `PROGRAM_ROOT` (the folder holding its `bin`, whose libraries
//! it may read).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The profiles, by name.
pub const PROFILES: &[(&str, &str)] = &[("swtpm", include_str!("../profiles/swtpm.sb"))];

pub fn profile(name: &str) -> Option<&'static str> {
    PROFILES.iter().find(|(n, _)| *n == name).map(|(_, p)| *p)
}

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub profile: String,
    /// `--param KEY=VALUE`, values as given.
    pub params: Vec<(String, PathBuf)>,
    /// `--max-open-files N`.
    pub max_open_files: Option<u64>,
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

pub const USAGE: &str = "usage: perp-sandbox --profile NAME [--param KEY=PATH]... \
                         [--max-open-files N] -- PROGRAM [ARGS]...";

/// Reads the command line (without the program's own name).
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Invocation, String> {
    let mut args = args.into_iter();
    let mut chosen = None;
    let mut params = Vec::new();
    let mut max_open_files = None;
    loop {
        let Some(arg) = args.next() else {
            return Err(USAGE.into());
        };
        let text = arg.to_str().ok_or("arguments before -- must be text")?;
        let mut value = |what: &str| args.next().ok_or_else(|| format!("{what} needs a value"));
        match text {
            "--" => break,
            "--profile" => {
                let name = value("--profile")?;
                let name = name.to_str().ok_or("unknown profile")?;
                if profile(name).is_none() {
                    let known: Vec<_> = PROFILES.iter().map(|(n, _)| *n).collect();
                    return Err(format!(
                        "unknown profile \"{name}\" (known: {})",
                        known.join(", ")
                    ));
                }
                chosen = Some(name.to_string());
            }
            "--param" => {
                let p = value("--param")?;
                let (key, path) = split_param(&p)?;
                if params.iter().any(|(k, _)| *k == key) {
                    return Err(format!("{key} given twice"));
                }
                params.push((key, path));
            }
            "--max-open-files" => {
                let n = value("--max-open-files")?;
                let n = n
                    .to_str()
                    .and_then(|n| n.parse().ok())
                    .ok_or("--max-open-files needs a number")?;
                max_open_files = Some(n);
            }
            other => return Err(format!("unknown option {other}\n{USAGE}")),
        }
    }
    let profile = chosen.ok_or("--profile is needed")?;
    let program = args.next().ok_or("no program to run")?.into();
    Ok(Invocation {
        profile,
        params,
        max_open_files,
        program,
        args: args.collect(),
    })
}

/// `KEY=/absolute/path`: keys are capitals, digits and `_`, and not the
/// two perp-sandbox sets itself.
fn split_param(p: &std::ffi::OsStr) -> Result<(String, PathBuf), String> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = p.as_bytes();
    let eq = bytes
        .iter()
        .position(|&b| b == b'=')
        .ok_or("--param needs KEY=PATH")?;
    let key = std::str::from_utf8(&bytes[..eq]).map_err(|_| "bad parameter name")?;
    let valid = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    if !valid {
        return Err(format!("bad parameter name \"{key}\""));
    }
    if key == "PROGRAM" || key == "PROGRAM_ROOT" {
        return Err(format!("{key} is set by perp-sandbox"));
    }
    let path = PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[eq + 1..]));
    if !path.is_absolute() {
        return Err(format!("{key} must be an absolute path"));
    }
    Ok((key.to_string(), path))
}

/// The parameters a profile reads: every `(param "NAME")`.
pub fn params_used(profile: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for part in profile.split("(param \"").skip(1) {
        if let Some(name) = part.split('"').next()
            && !names.iter().any(|n| n == name)
        {
            names.push(name.to_string());
        }
    }
    names
}

/// A path as Seatbelt sees it: with symlinks resolved (`/tmp` is
/// `/private/tmp` on a Mac), except a link at the end, which stays a link.
pub fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    let is_link = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    if !is_link && let Ok(p) = std::fs::canonicalize(path) {
        return Ok(p);
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => Ok(std::fs::canonicalize(parent)?.join(name)),
        _ => std::fs::canonicalize(path),
    }
}

/// The program's real path: as given if it has a `/`, else found on PATH.
pub fn find_program(program: &Path) -> Result<PathBuf, String> {
    let found = if program.components().count() > 1 || program.is_absolute() {
        Some(program.to_path_buf())
    } else {
        std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|d| d.join(program))
                .find(|p| p.is_file())
        })
    };
    let found = found.ok_or_else(|| format!("{} not found", program.display()))?;
    std::fs::canonicalize(&found).map_err(|e| format!("{}: {e}", found.display()))
}

/// The folder whose files the program may read: the one above `bin`
/// (`qemu/bin/swtpm` → `qemu`, with `qemu/lib` beside it), else its own.
pub fn program_root(program: &Path) -> PathBuf {
    let dir = program.parent().unwrap_or(Path::new("/"));
    match dir.parent() {
        Some(up) if dir.file_name() == Some(std::ffi::OsStr::new("bin")) => up.to_path_buf(),
        _ => dir.to_path_buf(),
    }
}

/// Everything the profile gets: the given parameters as real paths, plus
/// `PROGRAM` and `PROGRAM_ROOT`. Each parameter the profile reads must be
/// there, and no other.
pub fn parameters(inv: &Invocation, program: &Path) -> Result<Vec<(String, String)>, String> {
    let text = profile(&inv.profile).ok_or("unknown profile")?;
    let mut out = vec![
        ("PROGRAM".to_string(), path_text(program)?),
        (
            "PROGRAM_ROOT".to_string(),
            path_text(&program_root(program))?,
        ),
    ];
    for (key, path) in &inv.params {
        let real = real_path(path).map_err(|e| format!("{key}: {}: {e}", path.display()))?;
        out.push((key.clone(), path_text(&real)?));
    }
    let used = params_used(text);
    if let Some(missing) = used.iter().find(|u| !out.iter().any(|(k, _)| k == *u)) {
        return Err(format!(
            "the {} profile needs --param {missing}=PATH",
            inv.profile
        ));
    }
    if let Some((extra, _)) = out.iter().find(|(k, _)| !used.contains(k)) {
        return Err(format!("the {} profile has no {extra}", inv.profile));
    }
    Ok(out)
}

fn path_text(p: &Path) -> Result<String, String> {
    let s = p
        .to_str()
        .ok_or_else(|| format!("{}: not UTF-8", p.display()))?;
    if s.contains('\0') {
        return Err(format!("{s}: has a NUL"));
    }
    Ok(s.to_string())
}

/// Applies `profile` to this process, for good.
#[cfg(target_os = "macos")]
pub fn apply(profile: &str, params: &[(String, String)]) -> Result<(), String> {
    use std::ffi::{CStr, CString, c_char, c_int};

    #[link(name = "sandbox")]
    unsafe extern "C" {
        fn sandbox_init_with_parameters(
            profile: *const c_char,
            flags: u64,
            parameters: *const *const c_char,
            errorbuf: *mut *mut c_char,
        ) -> c_int;
        fn sandbox_free_error(errorbuf: *mut c_char);
    }

    let profile = CString::new(profile).map_err(|_| "profile has a NUL")?;
    let strings: Vec<CString> = params
        .iter()
        .flat_map(|(k, v)| [k.as_str(), v.as_str()])
        .map(|s| CString::new(s).map_err(|_| "parameter has a NUL".to_string()))
        .collect::<Result<_, _>>()?;
    let mut list: Vec<*const c_char> = strings.iter().map(|s| s.as_ptr()).collect();
    list.push(std::ptr::null());
    let mut error: *mut c_char = std::ptr::null_mut();
    // SAFETY: NUL-terminated strings and a NULL-terminated key/value list
    // that outlive the call; flags 0 means `profile` is profile text.
    let rc =
        unsafe { sandbox_init_with_parameters(profile.as_ptr(), 0, list.as_ptr(), &mut error) };
    if rc == 0 {
        return Ok(());
    }
    let message = if error.is_null() {
        "sandbox_init_with_parameters failed".to_string()
    } else {
        // SAFETY: Seatbelt hands back a NUL-terminated message to free.
        let m = unsafe { CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned();
        unsafe { sandbox_free_error(error) };
        m
    };
    Err(message)
}

#[cfg(not(target_os = "macos"))]
pub fn apply(_profile: &str, _params: &[(String, String)]) -> Result<(), String> {
    Err("Seatbelt sandboxes exist only on macOS".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn reads_the_command_line() {
        let inv = parse_args(args(&[
            "--profile",
            "swtpm",
            "--param",
            "TPM_DIR=/vm/tpm",
            "--max-open-files",
            "256",
            "--",
            "/opt/swtpm",
            "socket",
            "--tpm2",
        ]))
        .unwrap();
        assert_eq!(inv.profile, "swtpm");
        assert_eq!(inv.params, [("TPM_DIR".into(), "/vm/tpm".into())]);
        assert_eq!(inv.max_open_files, Some(256));
        assert_eq!(inv.program, PathBuf::from("/opt/swtpm"));
        assert_eq!(inv.args, args(&["socket", "--tpm2"]));
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        let bad = |a: &[&str]| parse_args(args(a)).unwrap_err();
        assert!(bad(&["--", "/bin/true"]).contains("--profile"));
        assert!(bad(&["--profile", "nope", "--", "/bin/true"]).contains("unknown profile"));
        assert!(bad(&["--profile", "swtpm"]).contains("usage"));
        assert!(bad(&["--profile", "swtpm", "--"]).contains("no program"));
        assert!(bad(&["--profile", "swtpm", "--param", "tpm=/x", "--", "a"]).contains("bad"));
        assert!(bad(&["--profile", "swtpm", "--param", "X=rel", "--", "a"]).contains("absolute"));
        assert!(
            bad(&["--profile", "swtpm", "--param", "PROGRAM=/x", "--", "a"]).contains("set by")
        );
        assert!(
            bad(&[
                "--profile",
                "swtpm",
                "--param",
                "A=/x",
                "--param",
                "A=/y",
                "--",
                "a"
            ])
            .contains("twice")
        );
        assert!(bad(&["--frobnicate"]).contains("unknown option"));
    }

    #[test]
    fn every_profile_denies_by_default_and_names_its_parameters() {
        for (name, text) in PROFILES {
            assert!(text.contains("(deny default)"), "{name}");
            assert!(!text.contains("(allow default)"), "{name}");
            let used = params_used(text);
            assert!(used.contains(&"PROGRAM".to_string()), "{name}: {used:?}");
            assert!(
                used.contains(&"PROGRAM_ROOT".to_string()),
                "{name}: {used:?}"
            );
        }
        assert_eq!(
            params_used(profile("swtpm").unwrap()),
            ["PROGRAM", "PROGRAM_ROOT", "TPM_DIR", "TPM_LINK"]
        );
    }

    #[test]
    fn programs_read_the_folder_above_bin() {
        assert_eq!(
            program_root(Path::new("/App/Contents/Resources/qemu/bin/swtpm")),
            PathBuf::from("/App/Contents/Resources/qemu")
        );
        assert_eq!(
            program_root(Path::new("/work/target/debug/perp-sandbox-probe")),
            PathBuf::from("/work/target/debug")
        );
    }

    #[test]
    fn parameters_are_real_paths_and_must_match_the_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tpm");
        std::fs::create_dir(&dir).unwrap();
        let link = tmp.path().join("tpm-state");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        let real = std::fs::canonicalize(tmp.path()).unwrap();
        let inv = |params: Vec<(String, PathBuf)>| Invocation {
            profile: "swtpm".into(),
            params,
            max_open_files: None,
            program: "/x/bin/swtpm".into(),
            args: vec![],
        };
        let full = inv(vec![
            ("TPM_DIR".into(), dir.clone()),
            ("TPM_LINK".into(), link.clone()),
        ]);
        let got = parameters(&full, Path::new("/x/bin/swtpm")).unwrap();
        assert_eq!(
            got,
            [
                ("PROGRAM".into(), "/x/bin/swtpm".into()),
                ("PROGRAM_ROOT".into(), "/x".into()),
                ("TPM_DIR".into(), real.join("tpm").to_str().unwrap().into()),
                // The link stays a link.
                (
                    "TPM_LINK".into(),
                    real.join("tpm-state").to_str().unwrap().into()
                ),
            ]
        );
        let missing = inv(vec![("TPM_DIR".into(), dir.clone())]);
        assert!(
            parameters(&missing, Path::new("/x/bin/swtpm"))
                .unwrap_err()
                .contains("TPM_LINK")
        );
        let extra = inv(vec![
            ("TPM_DIR".into(), dir.clone()),
            ("TPM_LINK".into(), link),
            ("HOME_DIR".into(), dir),
        ]);
        assert!(
            parameters(&extra, Path::new("/x/bin/swtpm"))
                .unwrap_err()
                .contains("HOME_DIR")
        );
    }

    #[test]
    fn finds_programs_on_path() {
        let sh = find_program(Path::new("sh")).unwrap();
        assert!(sh.is_absolute(), "{}", sh.display());
        assert!(find_program(Path::new("no-such-program-perp")).is_err());
    }
}
